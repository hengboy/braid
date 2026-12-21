//! Bounded discovery and parsing of local Claude Code and Codex session histories.
//!
//! Scanning reads only a small metadata head of each session file to group project directories,
//! while importing reads bounded session files and produces Braid-owned history sessions. Every
//! limit is explicit: files scanned per source, imported sessions per project, turns per session
//! and bytes read per file.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use braid_core::storage::agent_history::{AgentHistorySession, AgentHistoryTurn};
use serde_json::Value;

/// Source identifier for Claude Code history.
pub const SOURCE_CLAUDE: &str = "claude";
/// Source identifier for Codex history.
pub const SOURCE_CODEX: &str = "codex";

const METADATA_READ_BYTES: u64 = 128 * 1024;
const METADATA_LINES: usize = 64;
const IMPORT_READ_BYTES: u64 = 8 * 1024 * 1024;
const MAX_SCANNED_FILES_PER_SOURCE: usize = 500;
const MAX_IMPORTED_SESSIONS_PER_PROJECT: usize = 100;
const MAX_TURNS_PER_SESSION: usize = 200;
const MAX_TITLE_CHARS: usize = 80;
const MAX_CODEX_DEPTH: usize = 4;
const FALLBACK_MODEL: &str = "imported";

/// One project directory discovered across the supported local agent histories.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentSessionProject {
    /// Canonical absolute project directory.
    pub path: String,
    /// Basename of the project directory.
    pub title: String,
    /// Sorted source identifiers that reported sessions for this project.
    pub sources: Vec<String>,
    /// Number of session files discovered for this project.
    pub thread_count: u32,
    /// Most recent session activity in epoch milliseconds.
    pub last_active_at: Option<i64>,
    /// Best-effort normalized Git origin, such as `github.com/owner/repo`.
    pub repo: Option<String>,
}

/// Result of scanning local agent histories for importable projects.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentSessionScan {
    /// Grouped project candidates.
    pub candidates: Vec<AgentSessionProject>,
    /// Whether a scan cap truncated the discovered file set.
    pub truncated: bool,
}

/// Result of reading the full sessions of one selected project.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentSessionRead {
    /// Parsed sessions ready for storage import.
    pub sessions: Vec<AgentHistorySession>,
    /// Session files skipped because they were too large or beyond the import cap.
    pub skipped_sessions: u32,
    /// Turns dropped after a session exceeded the per-session turn cap.
    pub skipped_turns: u32,
    /// Whether an import cap was hit while reading.
    pub truncated: bool,
}

#[derive(Debug, Clone)]
struct SessionFileMeta {
    source: &'static str,
    path: PathBuf,
    cwd: String,
    session_id: String,
    timestamp_ms: Option<i64>,
    mtime_ms: Option<i64>,
}

#[derive(Debug, Default)]
struct Discovery {
    files: Vec<PathBuf>,
    truncated: bool,
}

#[derive(Debug, Default)]
struct CandidateBuilder {
    path: String,
    title: String,
    sources: BTreeSet<String>,
    thread_count: u32,
    last_active_at: Option<i64>,
    repo: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    User,
    Assistant,
}

#[derive(Debug, Clone)]
struct RawMessage {
    role: Role,
    text: String,
    timestamp_ms: Option<i64>,
    model: Option<String>,
}

#[derive(Debug)]
struct PendingTurn {
    user_text: String,
    created_at: i64,
    assistant_parts: Vec<String>,
    finished_at: Option<i64>,
}

/// Scan both local agent history trees rooted at the default locations for `home`.
pub fn scan_agent_sessions(home: &Path) -> AgentSessionScan {
    let (claude_projects, codex_sessions) = default_roots(home);
    scan_agent_sessions_with_roots(&claude_projects, &codex_sessions)
}

/// Scan explicit Claude `projects` and Codex `sessions` roots.
pub fn scan_agent_sessions_with_roots(
    claude_projects: &Path,
    codex_sessions: &Path,
) -> AgentSessionScan {
    let mut truncated = false;
    let mut files_meta: Vec<SessionFileMeta> = Vec::new();

    let claude = discover_claude_files(claude_projects, MAX_SCANNED_FILES_PER_SOURCE);
    truncated |= claude.truncated;
    for path in claude.files {
        if let Some(meta) = claude_metadata(&path) {
            files_meta.push(meta);
        }
    }

    let codex = discover_codex_files(codex_sessions, MAX_SCANNED_FILES_PER_SOURCE);
    truncated |= codex.truncated;
    for path in codex.files {
        if let Some(meta) = codex_metadata(&path) {
            files_meta.push(meta);
        }
    }

    let mut grouped: BTreeMap<String, CandidateBuilder> = BTreeMap::new();
    for meta in files_meta {
        let builder = grouped
            .entry(meta.cwd.clone())
            .or_insert_with(|| CandidateBuilder {
                path: meta.cwd.clone(),
                title: project_title(&meta.cwd),
                repo: git_origin_repo(Path::new(&meta.cwd)),
                ..CandidateBuilder::default()
            });
        builder.sources.insert(meta.source.to_owned());
        builder.thread_count = builder.thread_count.saturating_add(1);
        let active_at = meta.mtime_ms.or(meta.timestamp_ms);
        builder.last_active_at = match (builder.last_active_at, active_at) {
            (Some(left), Some(right)) => Some(left.max(right)),
            (Some(left), None) => Some(left),
            (None, Some(right)) => Some(right),
            (None, None) => None,
        };
    }

    let mut candidates: Vec<AgentSessionProject> = grouped
        .into_values()
        .map(|builder| AgentSessionProject {
            path: builder.path,
            title: builder.title,
            sources: builder.sources.into_iter().collect(),
            thread_count: builder.thread_count,
            last_active_at: builder.last_active_at,
            repo: builder.repo,
        })
        .collect();
    candidates.sort_by(|left, right| {
        right
            .last_active_at
            .cmp(&left.last_active_at)
            .then_with(|| left.path.cmp(&right.path))
    });

    AgentSessionScan {
        candidates,
        truncated,
    }
}

/// Read the bounded sessions of one discovered project path from the requested sources.
pub fn read_agent_sessions(home: &Path, path: &Path, sources: &[String]) -> AgentSessionRead {
    let (claude_projects, codex_sessions) = default_roots(home);
    read_agent_sessions_with_roots(&claude_projects, &codex_sessions, path, sources)
}

/// Read the bounded sessions of one project from explicit Claude and Codex roots.
pub fn read_agent_sessions_with_roots(
    claude_projects: &Path,
    codex_sessions: &Path,
    path: &Path,
    sources: &[String],
) -> AgentSessionRead {
    let target = fs::canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .to_string();
    let include_claude = sources.is_empty() || sources.iter().any(|source| source == SOURCE_CLAUDE);
    let include_codex = sources.is_empty() || sources.iter().any(|source| source == SOURCE_CODEX);

    let mut read = AgentSessionRead::default();
    let mut matched: Vec<SessionFileMeta> = Vec::new();

    if include_claude {
        let discovery = discover_claude_files(claude_projects, MAX_SCANNED_FILES_PER_SOURCE);
        read.truncated |= discovery.truncated;
        for file in discovery.files {
            if let Some(meta) = claude_metadata(&file)
                && meta.cwd == target
            {
                matched.push(meta);
            }
        }
    }
    if include_codex {
        let discovery = discover_codex_files(codex_sessions, MAX_SCANNED_FILES_PER_SOURCE);
        read.truncated |= discovery.truncated;
        for file in discovery.files {
            if let Some(meta) = codex_metadata(&file)
                && meta.cwd == target
            {
                matched.push(meta);
            }
        }
    }

    matched.sort_by(|left, right| {
        let left_time = left.mtime_ms.or(left.timestamp_ms).unwrap_or(0);
        let right_time = right.mtime_ms.or(right.timestamp_ms).unwrap_or(0);
        right_time
            .cmp(&left_time)
            .then_with(|| left.path.cmp(&right.path))
    });
    if matched.len() > MAX_IMPORTED_SESSIONS_PER_PROJECT {
        read.skipped_sessions = read
            .skipped_sessions
            .saturating_add((matched.len() - MAX_IMPORTED_SESSIONS_PER_PROJECT) as u32);
        read.truncated = true;
        matched.truncate(MAX_IMPORTED_SESSIONS_PER_PROJECT);
    }

    for meta in matched {
        let Ok(file_length) = fs::metadata(&meta.path).map(|data| data.len()) else {
            read.skipped_sessions = read.skipped_sessions.saturating_add(1);
            continue;
        };
        if file_length > IMPORT_READ_BYTES {
            read.skipped_sessions = read.skipped_sessions.saturating_add(1);
            read.truncated = true;
            continue;
        }
        let Ok(file) = File::open(&meta.path) else {
            read.skipped_sessions = read.skipped_sessions.saturating_add(1);
            continue;
        };
        let mut bytes = Vec::new();
        let mut limited = file.take(IMPORT_READ_BYTES.saturating_add(1));
        if limited.read_to_end(&mut bytes).is_err() {
            read.skipped_sessions = read.skipped_sessions.saturating_add(1);
            continue;
        }
        if bytes.len() as u64 > IMPORT_READ_BYTES {
            read.skipped_sessions = read.skipped_sessions.saturating_add(1);
            read.truncated = true;
            continue;
        }
        let text = String::from_utf8_lossy(&bytes);
        let fallback_ms = meta.mtime_ms.or(meta.timestamp_ms).unwrap_or_default();
        let (mut turns, model) = match meta.source {
            SOURCE_CLAUDE => parse_claude_file(&text, fallback_ms),
            SOURCE_CODEX => parse_codex_file(&text, fallback_ms),
            _ => (Vec::new(), None),
        };
        if turns.len() > MAX_TURNS_PER_SESSION {
            read.skipped_turns = read
                .skipped_turns
                .saturating_add((turns.len() - MAX_TURNS_PER_SESSION) as u32);
            read.truncated = true;
            turns.truncate(MAX_TURNS_PER_SESSION);
        }
        let updated_at = meta
            .mtime_ms
            .or(meta.timestamp_ms)
            .or_else(|| {
                turns
                    .last()
                    .map(|turn| turn.finished_at.unwrap_or(turn.created_at))
            })
            .unwrap_or_default();
        let title = session_title(
            turns.first().map(|turn| turn.user_text.as_str()),
            meta.source,
        );
        let session_id = if meta.session_id.trim().is_empty() {
            file_stem(&meta.path)
        } else {
            meta.session_id.clone()
        };
        read.sessions.push(AgentHistorySession {
            source: meta.source.to_owned(),
            session_id,
            title,
            updated_at,
            model: Some(model.unwrap_or_else(|| FALLBACK_MODEL.to_owned())),
            turns,
        });
    }

    read
}

/// Resolve the default history roots beneath the caller-supplied home directory.
///
/// The injected home stays authoritative so tests and sandboxes never read ambient user history.
fn default_roots(home: &Path) -> (PathBuf, PathBuf) {
    (
        home.join(".claude").join("projects"),
        home.join(".codex").join("sessions"),
    )
}

fn discover_claude_files(root: &Path, limit: usize) -> Discovery {
    let mut files = Vec::new();
    let Ok(projects) = fs::read_dir(root) else {
        return Discovery::default();
    };
    for project in projects.flatten() {
        let Ok(file_type) = project.file_type() else {
            continue;
        };
        if !file_type.is_dir() {
            continue;
        }
        let Ok(entries) = fs::read_dir(project.path()) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_file() && is_jsonl(&entry.path()) {
                files.push(entry.path());
            }
        }
    }
    let truncated = sort_and_truncate_recent(&mut files, limit);
    Discovery { files, truncated }
}

fn discover_codex_files(root: &Path, limit: usize) -> Discovery {
    let mut files = Vec::new();
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_dir() {
                if depth < MAX_CODEX_DEPTH {
                    stack.push((entry.path(), depth + 1));
                }
            } else if file_type.is_file() && is_jsonl(&entry.path()) {
                files.push(entry.path());
            }
        }
    }
    let truncated = sort_and_truncate_recent(&mut files, limit);
    Discovery { files, truncated }
}

/// Keep the newest session files first, breaking equal mtimes by path, then apply the cap.
fn sort_and_truncate_recent(files: &mut Vec<PathBuf>, limit: usize) -> bool {
    files.sort_by(|left, right| {
        let left_mtime = file_mtime_ms(left).unwrap_or(i64::MIN);
        let right_mtime = file_mtime_ms(right).unwrap_or(i64::MIN);
        right_mtime.cmp(&left_mtime).then_with(|| left.cmp(right))
    });
    let truncated = files.len() > limit;
    if truncated {
        files.truncate(limit);
    }
    truncated
}

fn is_jsonl(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("jsonl"))
}

fn claude_metadata(path: &Path) -> Option<SessionFileMeta> {
    let mtime_ms = file_mtime_ms(path);
    let mut cwd: Option<String> = None;
    let mut session_id: Option<String> = None;
    let mut timestamp_ms: Option<i64> = None;

    for line in read_head_lines(path, METADATA_READ_BYTES, METADATA_LINES) {
        let Ok(value) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        let record_type = value
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if record_type != "user" && record_type != "assistant" {
            continue;
        }
        if cwd.is_none() {
            cwd = value
                .get("cwd")
                .and_then(Value::as_str)
                .filter(|value| !value.trim().is_empty())
                .map(str::to_owned);
        }
        if session_id.is_none() {
            session_id = value
                .get("sessionId")
                .and_then(Value::as_str)
                .or_else(|| value.get("session_id").and_then(Value::as_str))
                .filter(|value| !value.trim().is_empty())
                .map(str::to_owned);
        }
        if timestamp_ms.is_none() {
            timestamp_ms = value
                .get("timestamp")
                .and_then(Value::as_str)
                .and_then(parse_iso8601_ms);
        }
        if cwd.is_some() && session_id.is_some() && timestamp_ms.is_some() {
            break;
        }
    }

    let cwd = valid_existing_dir(cwd.as_deref()?)?;
    Some(SessionFileMeta {
        source: SOURCE_CLAUDE,
        path: path.to_path_buf(),
        cwd,
        session_id: session_id.unwrap_or_else(|| file_stem(path)),
        timestamp_ms,
        mtime_ms,
    })
}

fn codex_metadata(path: &Path) -> Option<SessionFileMeta> {
    let mtime_ms = file_mtime_ms(path);
    for line in read_head_lines(path, METADATA_READ_BYTES, METADATA_LINES) {
        let Ok(value) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        if value.get("type").and_then(Value::as_str) != Some("session_meta") {
            continue;
        }
        let payload = value.get("payload").filter(|payload| payload.is_object());
        let cwd = payload
            .and_then(|payload| payload.get("cwd"))
            .and_then(Value::as_str)
            .or_else(|| value.get("cwd").and_then(Value::as_str));
        let id = payload
            .and_then(|payload| payload.get("id"))
            .and_then(Value::as_str)
            .or_else(|| {
                payload
                    .and_then(|payload| payload.get("session_id"))
                    .and_then(Value::as_str)
            })
            .or_else(|| value.get("id").and_then(Value::as_str));
        let timestamp = payload
            .and_then(|payload| payload.get("timestamp"))
            .and_then(Value::as_str)
            .or_else(|| value.get("timestamp").and_then(Value::as_str));
        let cwd = valid_existing_dir(cwd?)?;
        return Some(SessionFileMeta {
            source: SOURCE_CODEX,
            path: path.to_path_buf(),
            cwd,
            session_id: id
                .filter(|value| !value.trim().is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| file_stem(path)),
            timestamp_ms: timestamp.and_then(parse_iso8601_ms),
            mtime_ms,
        });
    }
    None
}

fn parse_claude_file(text: &str, fallback_ms: i64) -> (Vec<AgentHistoryTurn>, Option<String>) {
    let mut messages = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let record_type = value
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if record_type != "user" && record_type != "assistant" {
            continue;
        }
        let message = value.get("message");
        let role_name = message
            .and_then(|message| message.get("role"))
            .and_then(Value::as_str)
            .unwrap_or(record_type);
        let role = match role_name {
            "user" => Role::User,
            "assistant" => Role::Assistant,
            _ => continue,
        };
        let content = message
            .and_then(|message| message.get("content"))
            .or_else(|| value.get("content"));
        let text = extract_content_text(content);
        if text.trim().is_empty() {
            continue;
        }
        let model = if role == Role::Assistant {
            message
                .and_then(|message| message.get("model"))
                .and_then(Value::as_str)
                .filter(|model| !model.trim().is_empty())
                .map(str::to_owned)
        } else {
            None
        };
        let timestamp_ms = value
            .get("timestamp")
            .and_then(Value::as_str)
            .and_then(parse_iso8601_ms);
        messages.push(RawMessage {
            role,
            text,
            timestamp_ms,
            model,
        });
    }
    build_turns(&messages, fallback_ms)
}

fn parse_codex_file(text: &str, fallback_ms: i64) -> (Vec<AgentHistoryTurn>, Option<String>) {
    let mut messages = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let record_type = value
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let timestamp_ms = value
            .get("timestamp")
            .and_then(Value::as_str)
            .and_then(parse_iso8601_ms);
        let Some(payload) = value.get("payload") else {
            continue;
        };
        let (role, text, model) = match record_type {
            "response_item" => {
                if payload.get("type").and_then(Value::as_str) != Some("message") {
                    continue;
                }
                let role = match payload.get("role").and_then(Value::as_str) {
                    Some("user") => Role::User,
                    Some("assistant") => Role::Assistant,
                    _ => continue,
                };
                let text = extract_content_text(payload.get("content"));
                let model = payload
                    .get("model")
                    .and_then(Value::as_str)
                    .filter(|model| !model.trim().is_empty())
                    .map(str::to_owned);
                (role, text, model)
            }
            "event_msg" => {
                let role = match payload.get("type").and_then(Value::as_str) {
                    Some("user_message") => Role::User,
                    Some("agent_message") => Role::Assistant,
                    _ => continue,
                };
                let Some(text) = payload_message_text(payload) else {
                    continue;
                };
                (role, text, None)
            }
            _ => continue,
        };
        if text.trim().is_empty() {
            continue;
        }
        messages.push(RawMessage {
            role,
            text,
            timestamp_ms,
            model,
        });
    }
    build_turns(&messages, fallback_ms)
}

fn extract_content_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter_map(|block| {
                let kind = block.get("type").and_then(Value::as_str)?;
                if kind == "text" || kind == "input_text" || kind == "output_text" {
                    block.get("text").and_then(Value::as_str)
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Some(Value::Object(object)) => object
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        _ => String::new(),
    }
}

fn payload_message_text(payload: &Value) -> Option<String> {
    if let Some(Value::String(message)) = payload.get("message") {
        return Some(message.clone());
    }
    if let Some(value) = payload.get("text") {
        if let Value::String(text) = value {
            return Some(text.clone());
        }
        let text = extract_content_text(Some(value));
        if !text.is_empty() {
            return Some(text);
        }
    }
    if let Some(message) = payload.get("message") {
        let text = extract_content_text(Some(message));
        if !text.is_empty() {
            return Some(text);
        }
    }
    None
}

fn build_turns(
    messages: &[RawMessage],
    fallback_ms: i64,
) -> (Vec<AgentHistoryTurn>, Option<String>) {
    let mut turns = Vec::new();
    let mut pending: Option<PendingTurn> = None;
    let mut model: Option<String> = None;

    for message in messages {
        match message.role {
            Role::User => {
                let text = message.text.trim();
                if text.is_empty() {
                    continue;
                }
                if let Some(turn) = pending.take()
                    && let Some(finished) = finish_turn(turn)
                {
                    turns.push(finished);
                }
                pending = Some(PendingTurn {
                    user_text: text.to_owned(),
                    created_at: message.timestamp_ms.unwrap_or(fallback_ms),
                    assistant_parts: Vec::new(),
                    finished_at: None,
                });
            }
            Role::Assistant => {
                if message
                    .model
                    .as_deref()
                    .is_some_and(|model| !model.trim().is_empty())
                {
                    model = message.model.clone();
                }
                let text = message.text.trim();
                if text.is_empty() {
                    continue;
                }
                let Some(turn) = pending.as_mut() else {
                    continue;
                };
                turn.assistant_parts.push(text.to_owned());
                if let Some(timestamp) = message.timestamp_ms {
                    turn.finished_at = Some(timestamp);
                }
            }
        }
    }
    if let Some(turn) = pending
        && let Some(finished) = finish_turn(turn)
    {
        turns.push(finished);
    }
    (turns, model)
}

fn finish_turn(pending: PendingTurn) -> Option<AgentHistoryTurn> {
    let user_text = pending.user_text.trim().to_owned();
    if user_text.is_empty() && pending.assistant_parts.is_empty() {
        return None;
    }
    let assistant_text = if pending.assistant_parts.is_empty() {
        None
    } else {
        Some(pending.assistant_parts.join("\n"))
    };
    let finished_at = assistant_text.as_ref().and_then(|_| pending.finished_at);
    Some(AgentHistoryTurn {
        user_text,
        assistant_text,
        created_at: pending.created_at,
        finished_at,
    })
}

fn session_title(first_user: Option<&str>, source: &str) -> String {
    let Some(text) = first_user else {
        return format!("{source} thread");
    };
    let single_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if single_line.is_empty() {
        return format!("{source} thread");
    }
    first_chars(&single_line, MAX_TITLE_CHARS)
        .trim_end()
        .to_owned()
}

fn first_chars(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

fn project_title(path: &str) -> String {
    Path::new(path)
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or(path)
        .to_owned()
}

fn valid_existing_dir(raw: &str) -> Option<String> {
    let path = Path::new(raw);
    if raw.trim().is_empty() || !path.is_absolute() {
        return None;
    }
    let canonical = fs::canonicalize(path).ok()?;
    if !canonical.is_dir() {
        return None;
    }
    Some(canonical.to_string_lossy().to_string())
}

fn read_head_lines(path: &Path, max_bytes: u64, max_lines: usize) -> Vec<String> {
    let Ok(file) = File::open(path) else {
        return Vec::new();
    };
    let mut bytes = Vec::new();
    let mut limited = file.take(max_bytes);
    if limited.read_to_end(&mut bytes).is_err() {
        return Vec::new();
    }
    String::from_utf8_lossy(&bytes)
        .lines()
        .take(max_lines)
        .map(str::to_owned)
        .collect()
}

fn file_mtime_ms(path: &Path) -> Option<i64> {
    fs::metadata(path)
        .ok()?
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|elapsed| elapsed.as_millis() as i64)
}

fn file_stem(path: &Path) -> String {
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or_default()
        .to_owned()
}

fn git_origin_repo(project_path: &Path) -> Option<String> {
    let dot_git = project_path.join(".git");
    let git_dir = if dot_git.is_dir() {
        dot_git
    } else if dot_git.is_file() {
        let content = fs::read_to_string(&dot_git).ok()?;
        let raw = content
            .lines()
            .find_map(|line| line.trim().strip_prefix("gitdir:"))?
            .trim();
        let path = PathBuf::from(raw);
        if path.is_absolute() {
            path
        } else {
            project_path.join(path)
        }
    } else {
        return None;
    };
    let config = fs::read_to_string(git_dir.join("config")).ok()?;
    let url = origin_url_from_config(&config)?;
    normalize_repo_url(&url)
}

fn origin_url_from_config(config: &str) -> Option<String> {
    let mut in_origin = false;
    for raw in config.lines() {
        let line = raw.trim();
        if line.starts_with('[') && line.ends_with(']') {
            let inner = &line[1..line.len() - 1];
            let mut parts = inner.split_whitespace();
            in_origin = parts
                .next()
                .is_some_and(|name| name.eq_ignore_ascii_case("remote"))
                && parts
                    .next()
                    .is_some_and(|name| name.trim_matches('"').eq_ignore_ascii_case("origin"));
            continue;
        }
        if !in_origin {
            continue;
        }
        if let Some((key, value)) = line.split_once('=')
            && key.trim().eq_ignore_ascii_case("url")
        {
            let value = value.trim().trim_matches('"');
            if !value.is_empty() {
                return Some(value.to_owned());
            }
        }
    }
    None
}

fn normalize_repo_url(raw: &str) -> Option<String> {
    let value = raw.trim().trim_end_matches('/');
    if value.is_empty() {
        return None;
    }
    if let Some(index) = value.find("://") {
        let rest = &value[index + 3..];
        let (authority, path) = match rest.split_once('/') {
            Some((authority, path)) => (authority, path),
            None => (rest, ""),
        };
        let authority = authority
            .rsplit_once('@')
            .map(|(_, host)| host)
            .unwrap_or(authority);
        let host = if let Some(stripped) = authority.strip_prefix('[') {
            stripped.split(']').next().unwrap_or(authority)
        } else {
            authority.split(':').next().unwrap_or(authority)
        };
        let path = path.trim_end_matches('/').trim_end_matches(".git");
        if host.is_empty() || path.is_empty() {
            return None;
        }
        return Some(format!("{host}/{path}"));
    }
    if let Some(colon_index) = value.find(':') {
        let (left, right) = value.split_at(colon_index);
        let right = &right[1..];
        if !left.contains('/') && !right.starts_with('/') {
            let host = left.rsplit_once('@').map(|(_, host)| host).unwrap_or(left);
            let path = right.trim_end_matches('/').trim_end_matches(".git");
            if !host.is_empty() && !path.is_empty() {
                return Some(format!("{host}/{path}"));
            }
        }
    }
    let path = value
        .trim_start_matches("./")
        .trim_matches('/')
        .trim_end_matches(".git");
    if path.is_empty() {
        None
    } else {
        Some(path.to_owned())
    }
}

/// Parse an ISO-8601 UTC timestamp with an optional fractional part and offset.
///
/// The parser works on bytes and requires ASCII digits at every fixed-width position, so any
/// malformed or non-ASCII input returns `None` without slicing across character boundaries.
fn parse_iso8601_ms(raw: &str) -> Option<i64> {
    let text = raw.trim();
    let bytes = text.as_bytes();
    if bytes.len() < 19
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || (bytes[10] != b'T' && bytes[10] != b' ')
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }
    let year = parse_ascii_u32(&bytes[0..4])? as i64;
    let month = parse_ascii_u32(&bytes[5..7])?;
    let day = parse_ascii_u32(&bytes[8..10])?;
    let hour = parse_ascii_u32(&bytes[11..13])? as i64;
    let minute = parse_ascii_u32(&bytes[14..16])? as i64;
    let second = parse_ascii_u32(&bytes[17..19])? as i64;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }

    let mut index = 19;
    let mut millis = 0i64;
    if bytes.get(index) == Some(&b'.') {
        index += 1;
        let start = index;
        while bytes.get(index).is_some_and(|byte| byte.is_ascii_digit()) {
            index += 1;
        }
        if index == start {
            return None;
        }
        for position in 0..3 {
            let digit = bytes
                .get(start + position)
                .filter(|byte| byte.is_ascii_digit())
                .map_or(0, |byte| i64::from(byte - b'0'));
            millis = millis * 10 + digit;
        }
    }

    let rest = &bytes[index..];
    let offset_minutes = if rest.is_empty() || rest == b"Z" || rest == b"z" {
        0
    } else if rest.len() == 6 && (rest[0] == b'+' || rest[0] == b'-') && rest[3] == b':' {
        let sign = if rest[0] == b'-' { -1i64 } else { 1i64 };
        let hours = parse_ascii_u32(&rest[1..3])? as i64;
        let minutes = parse_ascii_u32(&rest[4..6])? as i64;
        if hours > 23 || minutes > 59 {
            return None;
        }
        sign * (hours * 60 + minutes)
    } else {
        return None;
    };

    let days = days_from_civil(year, month, day);
    let seconds = days * 86_400 + hour * 3_600 + minute * 60 + second;
    Some(seconds * 1_000 + millis - offset_minutes * 60_000)
}

fn parse_ascii_u32(bytes: &[u8]) -> Option<u32> {
    if bytes.is_empty() || !bytes.iter().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let mut value = 0u32;
    for byte in bytes {
        value = value.checked_mul(10)?.checked_add(u32::from(byte - b'0'))?;
    }
    Some(value)
}

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let month = month as i64;
    let day = day as i64;
    let day_of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn temp_home() -> tempfile::TempDir {
        tempfile::tempdir().expect("temp dir")
    }

    fn write(path: &Path, content: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("parent dir");
        }
        fs::write(path, content).expect("write fixture");
    }

    #[test]
    fn parses_iso8601_utc_timestamps() {
        assert_eq!(parse_iso8601_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_iso8601_ms("2026-11-20T07:16:05.376Z"),
            Some(1_795_158_965_376)
        );
        assert_eq!(
            parse_iso8601_ms("2026-11-20T08:16:05+01:00"),
            Some(1_795_158_965_000)
        );
        assert_eq!(parse_iso8601_ms("not-a-timestamp"), None);
    }

    #[test]
    fn scans_and_reads_claude_and_codex_histories_with_git_repo() {
        let home = temp_home();
        let project = home.path().join("repo");
        fs::create_dir_all(&project).expect("project dir");
        let canonical_project = fs::canonicalize(&project).expect("canonical project");
        write(
            &canonical_project.join(".git/config"),
            "[core]\n\trepositoryformatversion = 0\n[remote \"origin\"]\n\turl = git@github.com:owner/repo.git\n",
        );

        let claude_projects = home.path().join(".claude/projects");
        let claude_file = claude_projects.join("-repo").join("claude-session.jsonl");
        let claude_content = format!(
            concat!(
                "{{\"type\":\"user\",\"cwd\":\"{}\",\"sessionId\":\"claude-session\",\"timestamp\":\"2026-11-20T07:16:05.000Z\",\"message\":{{\"role\":\"user\",\"content\":\"  Hello   claude\\nworld \"}}}}\n",
                "{{\"type\":\"assistant\",\"cwd\":\"{}\",\"sessionId\":\"claude-session\",\"timestamp\":\"2026-11-20T07:16:06.000Z\",\"message\":{{\"role\":\"assistant\",\"model\":\"claude-sonnet\",\"content\":[{{\"type\":\"text\",\"text\":\"Hi\"}},{{\"type\":\"tool_use\",\"name\":\"x\"}},{{\"type\":\"text\",\"text\":\"there\"}}]}}}}\n",
                "{{\"type\":\"assistant\",\"cwd\":\"{}\",\"sessionId\":\"claude-session\",\"timestamp\":\"2026-11-20T07:16:07.000Z\",\"message\":{{\"role\":\"assistant\",\"content\":[{{\"type\":\"text\",\"text\":\"More\"}}]}}}}\n"
            ),
            canonical_project.display(),
            canonical_project.display(),
            canonical_project.display()
        );
        write(&claude_file, &claude_content);
        // Subdirectories must not be scanned for Claude sessions.
        write(
            &claude_projects
                .join("-repo")
                .join("subagents")
                .join("nested.jsonl"),
            &claude_content,
        );

        let codex_sessions = home.path().join(".codex/sessions/2026/11/20");
        let codex_file = codex_sessions.join("rollout.jsonl");
        let codex_content = format!(
            concat!(
                "{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"codex-session\",\"cwd\":\"{}\",\"timestamp\":\"2026-11-21T08:00:00Z\"}}}}\n",
                "{{\"type\":\"response_item\",\"timestamp\":\"2026-11-21T08:00:01Z\",\"payload\":{{\"type\":\"message\",\"role\":\"user\",\"content\":[{{\"type\":\"input_text\",\"text\":\"Codex question\"}}]}}}}\n",
                "{{\"type\":\"response_item\",\"timestamp\":\"2026-11-21T08:00:02Z\",\"payload\":{{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{{\"type\":\"output_text\",\"text\":\"Codex answer\"}}]}}}}\n",
                "{{\"type\":\"response_item\",\"payload\":{{\"type\":\"function_call_output\",\"output\":\"ignored\"}}}}\n",
                "{{\"type\":\"event_msg\",\"timestamp\":\"2026-11-21T08:00:03Z\",\"payload\":{{\"type\":\"user_message\",\"message\":\"Second question\"}}}}\n",
                "{{\"type\":\"event_msg\",\"timestamp\":\"2026-11-21T08:00:04Z\",\"payload\":{{\"type\":\"agent_message\",\"text\":\"Second answer\"}}}}\n"
            ),
            canonical_project.display()
        );
        write(&codex_file, &codex_content);

        let scan =
            scan_agent_sessions_with_roots(&claude_projects, &home.path().join(".codex/sessions"));
        assert!(!scan.truncated);
        assert_eq!(scan.candidates.len(), 1);
        let candidate = &scan.candidates[0];
        assert_eq!(candidate.path, canonical_project.to_string_lossy());
        assert_eq!(candidate.title, "repo");
        assert_eq!(
            candidate.sources,
            vec!["claude".to_owned(), "codex".to_owned()]
        );
        assert_eq!(candidate.thread_count, 2);
        assert_eq!(candidate.repo.as_deref(), Some("github.com/owner/repo"));
        assert!(candidate.last_active_at.is_some());

        let read = read_agent_sessions_with_roots(
            &claude_projects,
            &home.path().join(".codex/sessions"),
            &canonical_project,
            &candidate.sources,
        );
        assert!(!read.truncated);
        assert_eq!(read.skipped_sessions, 0);
        let claude_session = read
            .sessions
            .iter()
            .find(|session| session.source == SOURCE_CLAUDE)
            .expect("claude session");
        assert_eq!(claude_session.session_id, "claude-session");
        assert_eq!(claude_session.model.as_deref(), Some("claude-sonnet"));
        assert_eq!(claude_session.title, "Hello claude world");
        assert_eq!(claude_session.turns.len(), 1);
        assert_eq!(claude_session.turns[0].user_text, "Hello   claude\nworld");
        assert_eq!(
            claude_session.turns[0].assistant_text.as_deref(),
            Some("Hi\nthere\nMore")
        );
        assert_eq!(claude_session.turns[0].created_at, 1_795_158_965_000);
        assert_eq!(claude_session.turns[0].finished_at, Some(1_795_158_967_000));

        let codex_session = read
            .sessions
            .iter()
            .find(|session| session.source == SOURCE_CODEX)
            .expect("codex session");
        assert_eq!(codex_session.session_id, "codex-session");
        assert_eq!(codex_session.model.as_deref(), Some("imported"));
        assert_eq!(codex_session.title, "Codex question");
        assert_eq!(codex_session.turns.len(), 2);
        assert_eq!(codex_session.turns[0].user_text, "Codex question");
        assert_eq!(
            codex_session.turns[0].assistant_text.as_deref(),
            Some("Codex answer")
        );
        assert_eq!(codex_session.turns[1].user_text, "Second question");
        assert_eq!(
            codex_session.turns[1].assistant_text.as_deref(),
            Some("Second answer")
        );
    }

    #[test]
    fn scan_groups_projects_and_skips_missing_or_relative_cwds() {
        let home = temp_home();
        let exists = home.path().join("exists");
        fs::create_dir_all(&exists).expect("project dir");
        let canonical_exists = fs::canonicalize(&exists).expect("canonical");

        let claude_projects = home.path().join(".claude/projects");
        write(
            &claude_projects.join("a").join("one.jsonl"),
            &format!(
                "{{\"type\":\"user\",\"cwd\":\"{}\",\"sessionId\":\"s1\",\"timestamp\":\"2026-01-01T00:00:00Z\",\"message\":{{\"role\":\"user\",\"content\":\"one\"}}}}\n",
                canonical_exists.display()
            ),
        );
        write(
            &claude_projects.join("b").join("missing.jsonl"),
            "{\"type\":\"user\",\"cwd\":\"/definitely/not/a/real/braid/path\",\"sessionId\":\"s2\",\"message\":{\"role\":\"user\",\"content\":\"two\"}}\n",
        );
        write(
            &claude_projects.join("c").join("relative.jsonl"),
            "{\"type\":\"user\",\"cwd\":\"relative/path\",\"sessionId\":\"s3\",\"message\":{\"role\":\"user\",\"content\":\"three\"}}\n",
        );
        write(
            &claude_projects.join("d").join("nocwd.jsonl"),
            "{\"type\":\"user\",\"sessionId\":\"s4\",\"message\":{\"role\":\"user\",\"content\":\"four\"}}\n",
        );

        let scan =
            scan_agent_sessions_with_roots(&claude_projects, &home.path().join(".codex/sessions"));
        assert_eq!(scan.candidates.len(), 1);
        assert_eq!(scan.candidates[0].path, canonical_exists.to_string_lossy());
        assert_eq!(scan.candidates[0].sources, vec!["claude".to_owned()]);
        assert_eq!(scan.candidates[0].thread_count, 1);
        assert_eq!(scan.candidates[0].repo, None);
    }

    #[test]
    fn read_caps_session_size_and_turns() {
        let home = temp_home();
        let project = home.path().join("repo");
        fs::create_dir_all(&project).expect("project dir");
        let canonical_project = fs::canonicalize(&project).expect("canonical");
        let claude_projects = home.path().join(".claude/projects");

        let mut huge = String::new();
        huge.push_str(&format!(
            "{{\"type\":\"user\",\"cwd\":\"{}\",\"sessionId\":\"huge\",\"message\":{{\"role\":\"user\",\"content\":\"x\"}}}}\n",
            canonical_project.display()
        ));
        huge.push_str(&" ".repeat(8 * 1024 * 1024));
        write(&claude_projects.join("p").join("huge.jsonl"), &huge);

        let mut many_turns = String::new();
        for index in 0..205 {
            many_turns.push_str(&format!(
                "{{\"type\":\"user\",\"cwd\":\"{}\",\"sessionId\":\"many\",\"timestamp\":\"2026-01-01T00:00:00Z\",\"message\":{{\"role\":\"user\",\"content\":\"q{index}\"}}}}\n",
                canonical_project.display()
            ));
            many_turns.push_str(&format!(
                "{{\"type\":\"assistant\",\"cwd\":\"{}\",\"sessionId\":\"many\",\"message\":{{\"role\":\"assistant\",\"content\":\"a{index}\"}}}}\n",
                canonical_project.display()
            ));
        }
        write(&claude_projects.join("p").join("many.jsonl"), &many_turns);

        let read = read_agent_sessions_with_roots(
            &claude_projects,
            &home.path().join(".codex/sessions"),
            &canonical_project,
            &["claude".to_owned()],
        );
        assert_eq!(read.skipped_sessions, 1);
        assert_eq!(read.sessions.len(), 1);
        assert_eq!(read.sessions[0].turns.len(), MAX_TURNS_PER_SESSION);
        assert_eq!(read.skipped_turns, 5);
        assert!(read.truncated);
    }

    #[test]
    fn normalize_repo_url_handles_common_origins() {
        assert_eq!(
            normalize_repo_url("https://github.com/owner/repo.git"),
            Some("github.com/owner/repo".to_owned())
        );
        assert_eq!(
            normalize_repo_url("git@github.com:owner/repo.git"),
            Some("github.com/owner/repo".to_owned())
        );
        assert_eq!(
            normalize_repo_url("ssh://git@github.com/owner/repo.git"),
            Some("github.com/owner/repo".to_owned())
        );
    }
    #[test]
    fn malformed_non_ascii_timestamps_return_none_without_panicking() {
        assert_eq!(parse_iso8601_ms("2026-11-20T07:16:你"), None);
        assert_eq!(parse_iso8601_ms("2026-11-20T07:16:05+你ab"), None);
        assert_eq!(parse_iso8601_ms("2026-11-20T07:16:05.你Z"), None);
        assert_eq!(parse_iso8601_ms("2026-11-20T07:16:0你Z"), None);
    }

    #[test]
    fn malformed_timestamp_falls_back_while_scanning_and_reading() {
        let home = temp_home();
        let project = home.path().join("repo");
        fs::create_dir_all(&project).expect("project dir");
        let canonical_project = fs::canonicalize(&project).expect("canonical");
        let claude_projects = home.path().join(".claude/projects");
        let file = claude_projects.join("p").join("bad-timestamp.jsonl");
        let content = format!(
            concat!(
                "{{\"type\":\"user\",\"cwd\":\"{}\",\"sessionId\":\"bad-ts\",\"timestamp\":\"2026-11-20T07:16:你\",\"message\":{{\"role\":\"user\",\"content\":\"Question\"}}}}\n",
                "{{\"type\":\"assistant\",\"cwd\":\"{}\",\"sessionId\":\"bad-ts\",\"timestamp\":\"2026-11-20T07:16:05+你ab\",\"message\":{{\"role\":\"assistant\",\"content\":\"Answer\"}}}}\n"
            ),
            canonical_project.display(),
            canonical_project.display()
        );
        write(&file, &content);
        let fallback = file_mtime_ms(&file).expect("file mtime");

        let scan =
            scan_agent_sessions_with_roots(&claude_projects, &home.path().join(".codex/sessions"));
        assert_eq!(scan.candidates.len(), 1);
        assert_eq!(scan.candidates[0].thread_count, 1);

        let read = read_agent_sessions_with_roots(
            &claude_projects,
            &home.path().join(".codex/sessions"),
            &canonical_project,
            &["claude".to_owned()],
        );
        assert_eq!(read.sessions.len(), 1);
        assert_eq!(read.sessions[0].turns.len(), 1);
        assert_eq!(read.sessions[0].turns[0].user_text, "Question");
        assert_eq!(
            read.sessions[0].turns[0].assistant_text.as_deref(),
            Some("Answer")
        );
        assert_eq!(read.sessions[0].turns[0].created_at, fallback);
        assert_eq!(read.sessions[0].turns[0].finished_at, None);
    }

    #[test]
    fn discovery_cap_retains_most_recent_files() {
        use std::time::{Duration, SystemTime};

        let home = temp_home();
        let old = home.path().join("old.jsonl");
        let middle = home.path().join("middle.jsonl");
        let new = home.path().join("new.jsonl");
        for path in [&old, &middle, &new] {
            fs::write(path, "{}\n").expect("write fixture");
        }
        let base = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        for (path, seconds) in [(&old, 10u64), (&middle, 20), (&new, 30)] {
            let file = fs::OpenOptions::new()
                .write(true)
                .open(path)
                .expect("open fixture");
            file.set_modified(base + Duration::from_secs(seconds))
                .expect("set mtime");
        }

        let mut files = vec![old.clone(), middle.clone(), new.clone()];
        let truncated = sort_and_truncate_recent(&mut files, 2);
        assert!(truncated);
        assert_eq!(files, vec![new, middle]);
    }
}
