//! Structured page snapshot engine: AXTree + DOM projection, OOPIF flattening, stable refs,
//! hard output budgets, sensitive-page masking and incremental subtree-hash diff.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use async_trait::async_trait;
use braid_protocol::browser::{
    BrowserAuthNotice, BrowserAuthNoticeKind, BrowserPolicy, BrowserSession, BrowserSnapshot,
    BrowserSnapshotDiff, BrowserSnapshotFormat, BrowserSnapshotNode, BrowserSnapshotRequest,
};
use serde_json::Value;
use uuid::Uuid;

use crate::engine::BrowserEngine;
use crate::error::{BrowserError, BrowserResult};
use crate::policy::PolicyEngine;
use crate::sandbox::registrable_domain;

const SENSITIVE_TEXT_MASK: &str = "[REDACTED: sensitive page requires human handoff]";
const VALUE_MASK: &str = "[REDACTED]";
const MAIN_FRAME_ID: &str = "main";

const INTERACTIVE_ROLES: &[&str] = &[
    "button",
    "link",
    "textbox",
    "searchbox",
    "checkbox",
    "radio",
    "combobox",
    "listbox",
    "menuitem",
    "menuitemcheckbox",
    "menuitemradio",
    "option",
    "slider",
    "spinbutton",
    "switch",
    "tab",
    "treeitem",
    "scrollbar",
    "a",
    "input",
    "select",
    "textarea",
    "summary",
];

/// Hard bounds and in-memory cache sizing for snapshots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SnapshotConfig {
    pub max_interactive_nodes: u32,
    pub max_text_bytes: u64,
    pub cache_capacity: usize,
}

impl Default for SnapshotConfig {
    fn default() -> Self {
        Self {
            max_interactive_nodes: 200,
            max_text_bytes: 8 * 1024,
            cache_capacity: 64,
        }
    }
}

/// Engine-independent snapshot options.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SnapshotRequest {
    pub include_diff: bool,
    pub include_screenshot: bool,
    pub max_nodes: Option<u32>,
}

/// In-memory handle mapping a short `eN` ref to its frame/backend identity and geometry.
#[derive(Debug, Clone, PartialEq)]
pub struct ElementHandle {
    pub session_id: String,
    pub snapshot_id: String,
    pub node_ref: String,
    pub generation: u64,
    pub frame_id: String,
    pub backend_node_id: Option<i64>,
    pub role: String,
    pub name: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl ElementHandle {
    fn from_node(
        session_id: &str,
        snapshot_id: &str,
        generation: u64,
        node: &BrowserSnapshotNode,
    ) -> Self {
        Self {
            session_id: session_id.to_owned(),
            snapshot_id: snapshot_id.to_owned(),
            node_ref: node.node_ref.clone(),
            generation,
            frame_id: node.frame_id.clone(),
            backend_node_id: node.backend_node_id,
            role: node.role.clone(),
            name: node.name.clone(),
            x: node.x,
            y: node.y,
            width: node.width,
            height: node.height,
        }
    }
}

/// Flattened capture of one out-of-process iframe frame.
#[derive(Debug, Clone, Default)]
pub struct OopifFrameCapture {
    pub frame_id: String,
    pub origin: String,
    pub url: Option<String>,
    pub ax_tree: Value,
    pub dom_snapshot: Option<Value>,
}

/// Raw page capture merged by [`SnapshotEngine`].
#[derive(Debug, Clone, Default)]
pub struct SnapshotCapture {
    pub url: String,
    pub title: String,
    pub ax_tree: Value,
    pub dom_snapshot: Value,
    pub oopif_frames: Vec<OopifFrameCapture>,
    pub allowed_oopif_origins: Vec<String>,
    pub captured_at: i64,
}

impl SnapshotCapture {
    /// Create a capture for one main frame document.
    pub fn new(
        url: impl Into<String>,
        title: impl Into<String>,
        ax_tree: Value,
        dom_snapshot: Value,
    ) -> Self {
        Self {
            url: url.into(),
            title: title.into(),
            ax_tree,
            dom_snapshot,
            oopif_frames: Vec::new(),
            allowed_oopif_origins: Vec::new(),
            captured_at: 0,
        }
    }

    /// Attach one flattened OOPIF frame capture.
    pub fn with_oopif_frame(mut self, frame: OopifFrameCapture) -> Self {
        self.oopif_frames.push(frame);
        self
    }

    /// Set the authorized cross-site OOPIF origins.
    pub fn with_allowed_oopif_origins(mut self, origins: Vec<String>) -> Self {
        self.allowed_oopif_origins = origins;
        self
    }
}

/// Concurrent CDP page source used to fetch AXTree, DOMSnapshot and OOPIF frames.
#[async_trait]
pub trait SnapshotCdpSource: Send + Sync {
    /// Call `Accessibility.getFullAXTree` for the main frame.
    async fn get_full_ax_tree(&self, session_id: &str) -> BrowserResult<Value>;

    /// Call `DOMSnapshot.captureSnapshot` for the main frame layout/visibility.
    async fn capture_dom_snapshot(&self, session_id: &str) -> BrowserResult<Value>;

    /// Collect flattened OOPIF frame captures via `Target.setAutoAttach { flatten: true }`.
    async fn collect_oopif_frames(&self, session_id: &str)
    -> BrowserResult<Vec<OopifFrameCapture>>;
}

/// Captures, budgets, masks, validates and diffs browser snapshots.
pub struct SnapshotEngine {
    config: SnapshotConfig,
    cache: HashMap<String, VecDeque<BrowserSnapshot>>,
    handles: HashMap<String, VecDeque<ElementHandle>>,
    generations: HashMap<String, u64>,
}

impl SnapshotEngine {
    /// Create a snapshot engine.
    pub fn new(config: SnapshotConfig) -> Self {
        Self {
            config,
            cache: HashMap::new(),
            handles: HashMap::new(),
            generations: HashMap::new(),
        }
    }

    /// Current snapshot configuration.
    pub fn config(&self) -> &SnapshotConfig {
        &self.config
    }

    /// Invalidate cached snapshots and handles of a session (for example after navigation).
    pub fn invalidate_session(&mut self, session_id: &str) {
        self.cache.remove(session_id);
        self.handles.remove(session_id);
    }

    /// Explicit navigation hook: every cached ref of the session becomes stale.
    pub fn on_navigation(&mut self, session_id: &str) {
        self.invalidate_session(session_id);
    }

    /// Capture one snapshot through the engine and retain it in the in-memory LRU cache.
    pub async fn capture(
        &mut self,
        engine: &dyn BrowserEngine,
        session: &BrowserSession,
        request: &SnapshotRequest,
    ) -> BrowserResult<BrowserSnapshot> {
        let protocol_request = BrowserSnapshotRequest {
            include_diff: request.include_diff,
            max_nodes: request
                .max_nodes
                .or(Some(self.config.max_interactive_nodes)),
        };
        let mut snapshot = engine
            .capture_snapshot(&session.session_id, &protocol_request)
            .await?;
        if snapshot.session_id.is_empty() {
            snapshot.session_id = session.session_id.clone();
        }
        if snapshot.url.is_empty() {
            snapshot.url = session.url.clone();
        }
        if snapshot.title.is_empty() {
            snapshot.title = session.title.clone();
        }
        if snapshot.format == BrowserSnapshotFormat::Unknown {
            snapshot.format = BrowserSnapshotFormat::Combined;
        }
        self.finish_snapshot(&session.session_id, snapshot, request)
    }

    /// Fetch AXTree, DOM layout snapshot and OOPIF frames concurrently and merge them.
    pub async fn capture_from_source(
        &mut self,
        source: &dyn SnapshotCdpSource,
        session: &BrowserSession,
        policy: Option<&BrowserPolicy>,
        request: &SnapshotRequest,
    ) -> BrowserResult<BrowserSnapshot> {
        let (ax_tree, dom_snapshot, oopif_frames) = tokio::try_join!(
            source.get_full_ax_tree(&session.session_id),
            source.capture_dom_snapshot(&session.session_id),
            source.collect_oopif_frames(&session.session_id),
        )?;
        let dom_index = parse_dom_snapshot(&dom_snapshot);
        let url = dom_index
            .document_url
            .clone()
            .unwrap_or_else(|| session.url.clone());
        let title = dom_index
            .title
            .clone()
            .unwrap_or_else(|| session.title.clone());
        let allowed_origins = policy
            .map(|policy| policy.allowed_origins.clone())
            .unwrap_or_default();
        let capture = SnapshotCapture {
            url,
            title,
            ax_tree,
            dom_snapshot,
            oopif_frames,
            allowed_oopif_origins: allowed_origins,
            captured_at: braid_core::now_ms(),
        };
        self.build_snapshot(&session.session_id, capture, request)
    }

    /// Merge a raw capture into a budgeted, masked snapshot with stable refs and optional diff.
    pub fn build_snapshot(
        &mut self,
        session_id: &str,
        capture: SnapshotCapture,
        request: &SnapshotRequest,
    ) -> BrowserResult<BrowserSnapshot> {
        let mut nodes = Vec::new();
        let main_index = parse_dom_snapshot(&capture.dom_snapshot);
        let mut seen_backends = HashSet::new();
        parse_ax_tree_into(
            &capture.ax_tree,
            MAIN_FRAME_ID,
            &main_index,
            &mut seen_backends,
            &mut nodes,
        );
        append_dom_fallback(&main_index, MAIN_FRAME_ID, &mut seen_backends, &mut nodes);
        for frame in &capture.oopif_frames {
            if !oopif_frame_authorized(&capture.url, frame, &capture.allowed_oopif_origins) {
                continue;
            }
            let frame_index = frame
                .dom_snapshot
                .as_ref()
                .map(parse_dom_snapshot)
                .unwrap_or_default();
            let mut frame_seen = HashSet::new();
            parse_ax_tree_into(
                &frame.ax_tree,
                &frame.frame_id,
                &frame_index,
                &mut frame_seen,
                &mut nodes,
            );
            append_dom_fallback(&frame_index, &frame.frame_id, &mut frame_seen, &mut nodes);
        }
        let text_excerpt = collect_text_excerpt(&nodes);
        let snapshot = BrowserSnapshot {
            snapshot_id: Uuid::now_v7().to_string(),
            session_id: session_id.to_owned(),
            generation: 0,
            url: capture.url,
            title: capture.title,
            format: BrowserSnapshotFormat::Combined,
            nodes,
            node_count: 0,
            text_excerpt,
            text_truncated: false,
            screenshot_blob_sha256: None,
            captured_at: if capture.captured_at > 0 {
                capture.captured_at
            } else {
                braid_core::now_ms()
            },
            diff: None,
        };
        self.finish_snapshot(session_id, snapshot, request)
    }

    /// Resolve a short-lived element handle from the in-memory LRU cache.
    pub fn resolve_ref(
        &self,
        session_id: &str,
        snapshot_id: &str,
        node_ref: &str,
    ) -> BrowserResult<ElementHandle> {
        self.handles
            .get(session_id)
            .and_then(|queue| {
                queue
                    .iter()
                    .find(|handle| handle.snapshot_id == snapshot_id && handle.node_ref == node_ref)
                    .cloned()
            })
            .ok_or(BrowserError::StaleSnapshot)
    }

    /// Resolve a short-lived element reference within a snapshot.
    pub fn validate_ref<'a>(
        &self,
        snapshot: &'a BrowserSnapshot,
        node_ref: &str,
    ) -> BrowserResult<&'a BrowserSnapshotNode> {
        snapshot
            .nodes
            .iter()
            .find(|node| node.node_ref == node_ref)
            .ok_or(BrowserError::StaleSnapshot)
    }

    /// Compute an incremental diff between two consecutive snapshots using subtree hashes.
    pub fn diff(&self, previous: &BrowserSnapshot, next: &BrowserSnapshot) -> BrowserSnapshotDiff {
        let previous_by_key: BTreeMap<String, &BrowserSnapshotNode> = previous
            .nodes
            .iter()
            .map(|node| (node_identity_key(node), node))
            .collect();
        let next_keys: HashSet<String> = next.nodes.iter().map(node_identity_key).collect();
        let mut added = Vec::new();
        let mut changed = Vec::new();
        let mut unchanged_count = 0u32;
        for node in &next.nodes {
            let key = node_identity_key(node);
            match previous_by_key.get(&key) {
                None => added.push(node.clone()),
                Some(before) => {
                    if subtree_hash(before) == subtree_hash(node) {
                        unchanged_count = unchanged_count.saturating_add(1);
                    } else {
                        changed.push(node.clone());
                    }
                }
            }
        }
        let removed_refs = previous
            .nodes
            .iter()
            .filter(|node| !next_keys.contains(&node_identity_key(node)))
            .map(|node| node.node_ref.clone())
            .collect();
        BrowserSnapshotDiff {
            base_snapshot_id: previous.snapshot_id.clone(),
            added,
            removed_refs,
            changed,
            unchanged_count,
        }
    }

    fn finish_snapshot(
        &mut self,
        session_id: &str,
        mut snapshot: BrowserSnapshot,
        request: &SnapshotRequest,
    ) -> BrowserResult<BrowserSnapshot> {
        snapshot.session_id = session_id.to_owned();
        if snapshot.snapshot_id.is_empty() {
            snapshot.snapshot_id = Uuid::now_v7().to_string();
        }
        let last_generation = self.generations.get(session_id).copied().unwrap_or(0);
        if snapshot.generation == 0 {
            snapshot.generation = last_generation.saturating_add(1);
        }
        let stored = self.generations.entry(session_id.to_owned()).or_insert(0);
        if snapshot.generation > *stored {
            *stored = snapshot.generation;
        }
        if snapshot.format == BrowserSnapshotFormat::Unknown {
            snapshot.format = BrowserSnapshotFormat::Combined;
        }
        if snapshot.captured_at == 0 {
            snapshot.captured_at = braid_core::now_ms();
        }

        // Hard output budget: never exceed configured interactive node cap or explicit request.
        let configured_cap = self.config.max_interactive_nodes as usize;
        let requested_cap = request
            .max_nodes
            .map(|value| value as usize)
            .unwrap_or(configured_cap);
        let node_cap = requested_cap.min(configured_cap);
        if snapshot.nodes.len() > node_cap {
            snapshot.nodes.truncate(node_cap);
        }
        let mut interactive_remaining = configured_cap;
        snapshot.nodes.retain(|node| {
            if node.interactive {
                if interactive_remaining == 0 {
                    return false;
                }
                interactive_remaining -= 1;
            }
            true
        });
        for (index, node) in snapshot.nodes.iter_mut().enumerate() {
            node.node_ref = format!("e{}", index + 1);
        }
        snapshot.node_count = snapshot.nodes.len() as u32;

        let max_text_bytes = usize::try_from(self.config.max_text_bytes).unwrap_or(usize::MAX);
        let already_truncated = snapshot.text_truncated;
        let (text, cut) = truncate_utf8(&snapshot.text_excerpt, max_text_bytes);
        snapshot.text_excerpt = text;
        snapshot.text_truncated = already_truncated || cut;

        if PolicyEngine::new().is_sensitive_host(&snapshot.url) {
            mask_sensitive_snapshot(&mut snapshot);
        }

        let computed_diff = if request.include_diff && snapshot.diff.is_none() {
            self.cache
                .get(session_id)
                .and_then(|queue| queue.front())
                .map(|previous| self.diff(previous, &snapshot))
        } else {
            None
        };
        if let Some(diff) = computed_diff {
            snapshot.diff = Some(diff);
        }

        self.remember_snapshot(session_id, &snapshot);
        Ok(snapshot)
    }

    fn remember_snapshot(&mut self, session_id: &str, snapshot: &BrowserSnapshot) {
        let capacity = self.config.cache_capacity;
        let mut evicted_ids = Vec::new();
        {
            let entry = self.cache.entry(session_id.to_owned()).or_default();
            entry.push_front(snapshot.clone());
            while entry.len() > capacity {
                if let Some(evicted) = entry.pop_back() {
                    evicted_ids.push(evicted.snapshot_id);
                }
            }
        }
        if !evicted_ids.is_empty()
            && let Some(handles) = self.handles.get_mut(session_id)
        {
            handles.retain(|handle| !evicted_ids.contains(&handle.snapshot_id));
        }
        let per_snapshot = self.config.max_interactive_nodes.max(1) as usize;
        let handle_capacity = capacity.saturating_mul(per_snapshot).max(per_snapshot);
        let handles = self.handles.entry(session_id.to_owned()).or_default();
        for node in snapshot.nodes.iter().rev() {
            handles.push_front(ElementHandle::from_node(
                session_id,
                &snapshot.snapshot_id,
                snapshot.generation,
                node,
            ));
        }
        while handles.len() > handle_capacity {
            handles.pop_back();
        }
    }
}

pub(crate) fn mask_sensitive_snapshot(snapshot: &mut BrowserSnapshot) {
    snapshot.title = VALUE_MASK.to_owned();
    snapshot.url = crate::audit::redact_url(&snapshot.url);
    snapshot.text_excerpt = SENSITIVE_TEXT_MASK.to_owned();
    snapshot.text_truncated = false;
    for node in &mut snapshot.nodes {
        node.name = VALUE_MASK.to_owned();
        if node.value.is_some() {
            node.value = Some(VALUE_MASK.to_owned());
        }
        if let Some(url) = &node.url {
            node.url = Some(crate::audit::redact_url(url));
        }
    }
}

fn truncate_utf8(text: &str, max_bytes: usize) -> (String, bool) {
    if text.len() <= max_bytes {
        return (text.to_owned(), false);
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    (text[..end].to_owned(), true)
}

/// Detect HTTP authentication errors, sign-in page redirects and 404 login prompts.
///
/// The result is host-observed evidence attached to [`braid_protocol::browser::BrowserActionEffects`]
/// so an agent immediately notices that its action landed on a login wall or an expired session.
pub fn detect_auth_notice(
    url: &str,
    http_status: impl Into<Option<u16>>,
    snapshot_text_or_title: &str,
) -> Option<BrowserAuthNotice> {
    let status = http_status.into();
    if let Some(status) = status
        && matches!(status, 401 | 403)
    {
        let message = if status == 401 {
            "HTTP 401 authentication required"
        } else {
            "HTTP 403 forbidden"
        };
        return Some(BrowserAuthNotice {
            kind: BrowserAuthNoticeKind::HttpAuthError,
            url: url.to_owned(),
            message: message.to_owned(),
        });
    }
    let lower_url = url.to_ascii_lowercase();
    let path = url::Url::parse(url)
        .ok()
        .map(|parsed| parsed.path().to_ascii_lowercase())
        .unwrap_or_else(|| lower_url.clone());
    if path.contains("/login")
        || path.contains("/signin")
        || path.contains("/sign-in")
        || path.contains("/auth")
        || path.contains("/oauth")
    {
        return Some(BrowserAuthNotice {
            kind: BrowserAuthNoticeKind::SignInPage,
            url: url.to_owned(),
            message: "Page is a sign-in or authentication entry".to_owned(),
        });
    }
    let lower_text = snapshot_text_or_title.to_ascii_lowercase();
    let login_prompt = [
        "sign in", "signin", "sign-in", "log in", "login", "password", "登录",
    ]
    .iter()
    .any(|needle| lower_text.contains(needle));
    if status == Some(404) && login_prompt {
        return Some(BrowserAuthNotice {
            kind: BrowserAuthNoticeKind::NotFoundSignInPrompt,
            url: url.to_owned(),
            message: "Not-found page prompted for sign-in".to_owned(),
        });
    }
    if login_prompt {
        return Some(BrowserAuthNotice {
            kind: BrowserAuthNoticeKind::SignInPage,
            url: url.to_owned(),
            message: "Page text or title indicates a sign-in screen".to_owned(),
        });
    }
    None
}

/// Fast deterministic subtree content hash of one snapshot node (FNV-1a 64-bit).
pub fn subtree_hash(node: &BrowserSnapshotNode) -> String {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    fn feed(hash: &mut u64, bytes: &[u8]) {
        for byte in bytes {
            *hash ^= u64::from(*byte);
            *hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        *hash ^= 0xff;
        *hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    feed(&mut hash, node.frame_id.as_bytes());
    feed(
        &mut hash,
        node.backend_node_id
            .map(|id| id.to_string())
            .unwrap_or_default()
            .as_bytes(),
    );
    feed(&mut hash, node.role.as_bytes());
    feed(&mut hash, node.name.as_bytes());
    feed(&mut hash, node.value.as_deref().unwrap_or("").as_bytes());
    feed(&mut hash, node.url.as_deref().unwrap_or("").as_bytes());
    feed(&mut hash, node.x.to_bits().to_le_bytes().as_slice());
    feed(&mut hash, node.y.to_bits().to_le_bytes().as_slice());
    feed(&mut hash, node.width.to_bits().to_le_bytes().as_slice());
    feed(&mut hash, node.height.to_bits().to_le_bytes().as_slice());
    feed(
        &mut hash,
        &[
            u8::from(node.visible),
            u8::from(node.interactive),
            u8::from(node.disabled),
        ],
    );
    format!("{hash:016x}")
}

fn node_identity_key(node: &BrowserSnapshotNode) -> String {
    match node.backend_node_id {
        Some(backend) => format!("{}:b:{backend}", node.frame_id),
        None => format!(
            "{}:f:{}:{}:{}:{}",
            node.frame_id, node.role, node.name, node.x, node.y
        ),
    }
}

fn oopif_frame_authorized(
    main_url: &str,
    frame: &OopifFrameCapture,
    allowed_origins: &[String],
) -> bool {
    let target_url = if !frame.origin.trim().is_empty() {
        frame.origin.trim().to_owned()
    } else {
        frame.url.clone().unwrap_or_default()
    };
    let Some(target_domain) = registrable_domain(&target_url) else {
        return false;
    };
    let parsed_target = if target_url.contains("://") {
        url::Url::parse(&target_url).ok()
    } else {
        url::Url::parse(&format!("https://{target_url}")).ok()
    };
    if let Some(parsed) = &parsed_target
        && allowed_origins
            .iter()
            .any(|pattern| crate::policy::origin_pattern_matches(parsed, pattern))
    {
        return true;
    }
    registrable_domain(main_url).is_some_and(|main_domain| main_domain == target_domain)
}

#[derive(Debug, Clone, Default)]
struct DomNodeInfo {
    tag: String,
    attrs: HashMap<String, String>,
    text: String,
    bbox: Option<(f64, f64, f64, f64)>,
    visible: bool,
}

#[derive(Debug, Clone, Default)]
struct DomLayoutIndex {
    by_backend: HashMap<i64, DomNodeInfo>,
    ordered_backends: Vec<i64>,
    document_url: Option<String>,
    title: Option<String>,
}

fn parse_dom_snapshot(value: &Value) -> DomLayoutIndex {
    let top_strings: Vec<String> = value
        .get("strings")
        .and_then(Value::as_array)
        .map(|strings| {
            strings
                .iter()
                .map(|entry| entry.as_str().unwrap_or_default().to_owned())
                .collect()
        })
        .unwrap_or_default();
    let mut index = DomLayoutIndex::default();
    let documents = value.get("documents").and_then(Value::as_array);
    if let Some(documents) = documents {
        for (doc_idx, doc) in documents.iter().enumerate() {
            let strings = doc
                .get("strings")
                .and_then(Value::as_array)
                .map(|entries| {
                    entries
                        .iter()
                        .map(|entry| entry.as_str().unwrap_or_default().to_owned())
                        .collect::<Vec<_>>()
                })
                .unwrap_or_else(|| top_strings.clone());
            if doc_idx == 0 {
                if let Some(raw) = doc.get("documentURL") {
                    let resolved = resolve_string(raw, &strings);
                    if !resolved.is_empty() {
                        index.document_url = Some(resolved);
                    }
                }
                if let Some(raw) = doc.get("title") {
                    let resolved = resolve_string(raw, &strings);
                    if !resolved.is_empty() {
                        index.title = Some(resolved);
                    }
                }
            }
            parse_dom_document(doc, &strings, &mut index);
        }
    } else if let Some(nodes) = value.get("nodes") {
        // Tolerate a flattened single-document fixture without the `documents` wrapper.
        let mut doc = serde_json::Map::new();
        doc.insert("nodes".to_owned(), nodes.clone());
        if let Some(layout) = value.get("layout") {
            doc.insert("layout".to_owned(), layout.clone());
        }
        parse_dom_document(&Value::Object(doc), &top_strings, &mut index);
    }
    index
}

fn parse_dom_document(doc: &Value, strings: &[String], index: &mut DomLayoutIndex) {
    let Some(nodes) = doc.get("nodes") else {
        return;
    };
    let mut node_index_to_backend: HashMap<usize, i64> = HashMap::new();
    if let Some(array) = nodes.as_array() {
        for (idx, node) in array.iter().enumerate() {
            let backend = node.get("backendNodeId").and_then(Value::as_i64);
            let Some(backend) = backend else {
                continue;
            };
            let tag = resolve_string(node.get("nodeName").unwrap_or(&Value::Null), strings)
                .to_ascii_lowercase();
            let text = resolve_string(node.get("nodeValue").unwrap_or(&Value::Null), strings);
            let attrs = parse_attributes(node.get("attributes"), strings);
            insert_dom_node(
                index,
                &mut node_index_to_backend,
                idx,
                backend,
                tag,
                text,
                attrs,
            );
        }
    } else if let Some(object) = nodes.as_object() {
        let names = object.get("nodeName").and_then(Value::as_array);
        let values = object.get("nodeValue").and_then(Value::as_array);
        let backends = object.get("backendNodeId").and_then(Value::as_array);
        let attrs = object.get("attributes").and_then(Value::as_array);
        let count = names.map(Vec::len).unwrap_or(0);
        for idx in 0..count {
            let Some(backend) = backends
                .and_then(|items| items.get(idx))
                .and_then(Value::as_i64)
            else {
                continue;
            };
            let tag = names
                .and_then(|items| items.get(idx))
                .map(|value| resolve_string(value, strings))
                .unwrap_or_default()
                .to_ascii_lowercase();
            let text = values
                .and_then(|items| items.get(idx))
                .map(|value| resolve_string(value, strings))
                .unwrap_or_default();
            let attrs = parse_attributes(attrs.and_then(|items| items.get(idx)), strings);
            insert_dom_node(
                index,
                &mut node_index_to_backend,
                idx,
                backend,
                tag,
                text,
                attrs,
            );
        }
    }

    let Some(layout) = doc.get("layout") else {
        return;
    };
    let layout_indices = layout.get("nodeIndex").and_then(Value::as_array);
    let bounds = layout.get("bounds").and_then(Value::as_array);
    let texts = layout.get("text").and_then(Value::as_array);
    let Some(layout_indices) = layout_indices else {
        return;
    };
    for (pos, node_index) in layout_indices.iter().enumerate() {
        let Some(node_idx) = node_index.as_u64().map(|idx| idx as usize) else {
            continue;
        };
        let Some(backend) = node_index_to_backend.get(&node_idx).copied() else {
            continue;
        };
        let Some(info) = index.by_backend.get_mut(&backend) else {
            continue;
        };
        if let Some(rect) = bounds
            .and_then(|items| items.get(pos))
            .and_then(parse_bounds)
        {
            info.bbox = Some(rect);
            info.visible = rect.2 > 0.0 && rect.3 > 0.0;
        }
        if let Some(raw_text) = texts.and_then(|items| items.get(pos)) {
            let text = resolve_string(raw_text, strings);
            if !text.is_empty() && info.text.is_empty() {
                info.text = text;
            }
        }
    }
}

fn insert_dom_node(
    index: &mut DomLayoutIndex,
    node_index_to_backend: &mut HashMap<usize, i64>,
    idx: usize,
    backend: i64,
    tag: String,
    text: String,
    attrs: HashMap<String, String>,
) {
    let info = DomNodeInfo {
        tag,
        attrs,
        text,
        bbox: None,
        visible: false,
    };
    if index.by_backend.insert(backend, info).is_none() {
        index.ordered_backends.push(backend);
    }
    node_index_to_backend.insert(idx, backend);
}

fn parse_bounds(value: &Value) -> Option<(f64, f64, f64, f64)> {
    if let Some(array) = value.as_array()
        && array.len() >= 4
    {
        return Some((
            array[0].as_f64()?,
            array[1].as_f64()?,
            array[2].as_f64()?,
            array[3].as_f64()?,
        ));
    }
    if let Some(object) = value.as_object() {
        let x = object.get("x")?.as_f64()?;
        let y = object.get("y")?.as_f64()?;
        let width = object.get("width").or_else(|| object.get("w"))?.as_f64()?;
        let height = object.get("height").or_else(|| object.get("h"))?.as_f64()?;
        return Some((x, y, width, height));
    }
    None
}

fn resolve_string(value: &Value, strings: &[String]) -> String {
    if let Some(text) = value.as_str() {
        return text.to_owned();
    }
    if let Some(idx) = value.as_u64() {
        return strings.get(idx as usize).cloned().unwrap_or_default();
    }
    String::new()
}

fn parse_attributes(value: Option<&Value>, strings: &[String]) -> HashMap<String, String> {
    let mut attrs = HashMap::new();
    let Some(value) = value else {
        return attrs;
    };
    if let Some(array) = value.as_array() {
        let mut idx = 0;
        while idx + 1 < array.len() {
            let name = resolve_string(&array[idx], strings);
            let attr_value = resolve_string(&array[idx + 1], strings);
            if !name.is_empty() {
                attrs.insert(name.to_ascii_lowercase(), attr_value);
            }
            idx += 2;
        }
    } else if let Some(object) = value.as_object() {
        for (key, val) in object {
            attrs.insert(key.to_ascii_lowercase(), resolve_string(val, strings));
        }
    }
    attrs
}

fn parse_ax_tree_into(
    ax_tree: &Value,
    frame_id: &str,
    dom: &DomLayoutIndex,
    seen_backends: &mut HashSet<i64>,
    out: &mut Vec<BrowserSnapshotNode>,
) {
    let nodes: Vec<&Value> = if let Some(array) = ax_tree.as_array() {
        array.iter().collect()
    } else if let Some(array) = ax_tree.get("nodes").and_then(Value::as_array) {
        array.iter().collect()
    } else {
        Vec::new()
    };
    for ax_node in nodes {
        if ax_node
            .get("ignored")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            continue;
        }
        let role_raw = ax_field_string(ax_node.get("role"));
        let role = role_raw.trim().to_ascii_lowercase();
        let backend_node_id = ax_node
            .get("backendDOMNodeId")
            .or_else(|| ax_node.get("backendNodeId"))
            .and_then(Value::as_i64);
        let dom_info = backend_node_id.and_then(|id| dom.by_backend.get(&id));
        let focusable = ax_property_bool(ax_node, "focusable")
            || ax_property_bool(ax_node, "editable")
            || ax_property_bool(ax_node, "focused");
        let disabled =
            ax_property_bool(ax_node, "disabled") || dom_info.is_some_and(dom_node_disabled);
        let dom_interactive = dom_info.is_some_and(dom_node_interactive);
        let interactive =
            INTERACTIVE_ROLES.contains(&role.as_str()) || focusable || dom_interactive;

        let mut name = ax_field_string(ax_node.get("name"));
        if name.trim().is_empty() {
            name = dom_name_fallback(dom_info);
        }
        let password = dom_info.is_some_and(|info| {
            info.attrs
                .get("type")
                .map(|kind| kind.eq_ignore_ascii_case("password"))
                .unwrap_or(false)
        });
        let mut value = ax_field_string_opt(ax_node.get("value"));
        if value
            .as_deref()
            .map(str::trim)
            .unwrap_or_default()
            .is_empty()
        {
            value = dom_info
                .and_then(|info| info.attrs.get("value").cloned())
                .filter(|text| !text.is_empty());
        }
        if password && value.is_some() {
            value = Some(VALUE_MASK.to_owned());
        }
        let url = ax_property_string(ax_node, "url").or_else(|| {
            dom_info
                .and_then(|info| info.attrs.get("href").cloned())
                .filter(|text| !text.is_empty())
        });

        let (x, y, width, height) = dom_info
            .and_then(|info| info.bbox)
            .unwrap_or((0.0, 0.0, 0.0, 0.0));
        let visible = match dom_info {
            Some(info) => info.visible,
            None => true,
        };
        if !visible {
            continue;
        }
        if !interactive
            && name.is_empty()
            && value.as_deref().unwrap_or_default().is_empty()
            && url.is_none()
        {
            continue;
        }
        if let Some(backend) = backend_node_id {
            seen_backends.insert(backend);
        }
        out.push(BrowserSnapshotNode {
            node_ref: String::new(),
            frame_id: frame_id.to_owned(),
            backend_node_id,
            role,
            name,
            value,
            url,
            x,
            y,
            width,
            height,
            visible,
            interactive,
            disabled,
        });
    }
}

fn append_dom_fallback(
    dom: &DomLayoutIndex,
    frame_id: &str,
    seen_backends: &mut HashSet<i64>,
    out: &mut Vec<BrowserSnapshotNode>,
) {
    for backend in &dom.ordered_backends {
        if seen_backends.contains(backend) {
            continue;
        }
        let Some(info) = dom.by_backend.get(backend) else {
            continue;
        };
        if !info.visible {
            continue;
        }
        let role_attr = info
            .attrs
            .get("role")
            .map(|value| value.to_ascii_lowercase());
        let interactive = dom_node_interactive(info)
            || role_attr
                .as_deref()
                .is_some_and(|role| INTERACTIVE_ROLES.contains(&role));
        if !interactive {
            continue;
        }
        let role = role_attr.unwrap_or_else(|| dom_role_for_tag(&info.tag).to_owned());
        let name = dom_name_fallback(Some(info));
        let password = info
            .attrs
            .get("type")
            .map(|kind| kind.eq_ignore_ascii_case("password"))
            .unwrap_or(false);
        let mut value = info
            .attrs
            .get("value")
            .cloned()
            .filter(|text| !text.is_empty());
        if password && value.is_some() {
            value = Some(VALUE_MASK.to_owned());
        }
        let url = info
            .attrs
            .get("href")
            .cloned()
            .filter(|text| !text.is_empty());
        let (x, y, width, height) = info.bbox.unwrap_or((0.0, 0.0, 0.0, 0.0));
        seen_backends.insert(*backend);
        out.push(BrowserSnapshotNode {
            node_ref: String::new(),
            frame_id: frame_id.to_owned(),
            backend_node_id: Some(*backend),
            role,
            name,
            value,
            url,
            x,
            y,
            width,
            height,
            visible: info.visible,
            interactive: true,
            disabled: dom_node_disabled(info),
        });
    }
}

fn dom_node_interactive(info: &DomNodeInfo) -> bool {
    matches!(
        info.tag.as_str(),
        "a" | "button" | "input" | "select" | "textarea" | "summary" | "option"
    ) || info
        .attrs
        .get("role")
        .is_some_and(|role| INTERACTIVE_ROLES.contains(&role.to_ascii_lowercase().as_str()))
}

fn dom_node_disabled(info: &DomNodeInfo) -> bool {
    info.attrs.contains_key("disabled")
        || info
            .attrs
            .get("aria-disabled")
            .is_some_and(|value| value.eq_ignore_ascii_case("true"))
}

fn dom_role_for_tag(tag: &str) -> &'static str {
    match tag {
        "a" => "link",
        "button" | "summary" => "button",
        "select" => "combobox",
        "textarea" => "textbox",
        "input" => "textbox",
        "option" => "option",
        _ => "generic",
    }
}

fn dom_name_fallback(info: Option<&DomNodeInfo>) -> String {
    let Some(info) = info else {
        return String::new();
    };
    for key in ["aria-label", "placeholder", "title"] {
        if let Some(value) = info.attrs.get(key).filter(|value| !value.trim().is_empty()) {
            return value.trim().to_owned();
        }
    }
    if !info.text.trim().is_empty() {
        return info.text.trim().chars().take(200).collect();
    }
    info.attrs
        .get("value")
        .filter(|value| !value.trim().is_empty())
        .map(|value| value.trim().chars().take(200).collect())
        .unwrap_or_default()
}

fn ax_field_string(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Object(map)) => map
            .get("value")
            .map(json_value_to_string)
            .unwrap_or_default(),
        Some(Value::Null) | None => String::new(),
        Some(other) => json_value_to_string(other),
    }
}

fn ax_field_string_opt(value: Option<&Value>) -> Option<String> {
    let text = ax_field_string(value);
    if text.is_empty() { None } else { Some(text) }
}

fn json_value_to_string(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => number.to_string(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn ax_property_value<'a>(node: &'a Value, name: &str) -> Option<&'a Value> {
    node.get("properties")?
        .as_array()?
        .iter()
        .find_map(|property| {
            let property_name = property.get("name").and_then(Value::as_str)?;
            (property_name == name)
                .then(|| property.get("value"))
                .flatten()
        })
}

fn ax_property_bool(node: &Value, name: &str) -> bool {
    match ax_property_value(node, name) {
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Object(map)) => map.get("value").and_then(Value::as_bool).unwrap_or(false),
        Some(Value::String(text)) => text.eq_ignore_ascii_case("true"),
        _ => false,
    }
}

fn ax_property_string(node: &Value, name: &str) -> Option<String> {
    let value = ax_property_value(node, name)?;
    let text = ax_field_string(Some(value));
    if text.is_empty() { None } else { Some(text) }
}

fn collect_text_excerpt(nodes: &[BrowserSnapshotNode]) -> String {
    let mut parts = Vec::new();
    for node in nodes {
        if !node.visible {
            continue;
        }
        if !node.name.is_empty() && node.name != VALUE_MASK {
            parts.push(node.name.clone());
        }
        if let Some(value) = &node.value
            && !value.is_empty()
            && value != VALUE_MASK
            && !parts.contains(value)
        {
            parts.push(value.clone());
        }
    }
    parts.join("\n")
}
