//! Managed Chromium engine.
//!
//! On macOS and Linux the engine launches an isolated Chromium process with
//! `--remote-debugging-pipe` (no listening TCP port), owns its process group through `setsid`,
//! stages termination as `SIGTERM -> 2s -> SIGKILL`, and multiplexes CDP over the NUL-delimited
//! pipe. Sessions map to flattened CDP targets; screencast frames are decoded, framed with the
//! binary [`ScreencastFrameHeader`] and acknowledged with a bounded in-flight permit pool.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use braid_protocol::browser::{
    BrowserActRequest, BrowserActResponse, BrowserAction, BrowserActionKind,
    BrowserActionPermission, BrowserActionResult, BrowserAppearanceMode, BrowserCapabilities,
    BrowserConsoleEntry, BrowserConsoleLevel, BrowserCookieInput, BrowserDisplayMode,
    BrowserDownload, BrowserDownloadStatus, BrowserGrabHoverRequest, BrowserGrabHoverResponse,
    BrowserGrabPayload, BrowserGrabRequest, BrowserHostFacts, BrowserNavigateResponse,
    BrowserNavigationError, BrowserNetworkEntry, BrowserPolicy, BrowserPromptRespondRequest,
    BrowserScreenshotRequest, BrowserScreenshotResponse, BrowserSession, BrowserSessionStatus,
    BrowserSnapshot, BrowserSnapshotFormat, BrowserSnapshotNode, BrowserSnapshotRequest,
    BrowserSpace, NavigateBrowserRequest, OpenBrowserSessionRequest, PolicyDecision,
    SCREENCAST_FRAME_FLAG_KEYFRAME, SCREENCAST_FRAME_FORMAT_JPEG, SCREENCAST_FRAME_FORMAT_PNG,
    SCREENCAST_FRAME_HEADER_LEN, SCREENCAST_FRAME_MAGIC, SCREENCAST_FRAME_VERSION,
    ScreencastFrameHeader,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::AsyncBufReadExt;
use tokio::sync::{Mutex, broadcast, watch};
use uuid::Uuid;

use crate::audit::truncate_utf8_bytes;
use crate::cdp::transport::base64_decode;
use crate::cdp::{CdpClient, CdpTransport, LoopbackWsTransport, PipeTransport};
use crate::engine::certificate::classify_navigation_error;
use crate::engine::discovery::BrowserDiscovery;
use crate::engine::grab::{
    GrabElementClip, build_grab_element_script, build_grab_hover_script, parse_grab_element_result,
    parse_grab_hover_result,
};
use crate::engine::prompts::prompt_from_dialog_event;
use crate::engine::{
    BrowserEngine, BrowserLaunchConfig, BrowserSpaceRuntime, DownloadEvent, EngineEvent,
    NativeWindowBounds, NavigationOutcome, SCREENCAST_MAX_FRAMES_IN_FLIGHT, ScreencastConfig,
};
use crate::error::{BrowserError, BrowserResult};
use crate::policy::PolicyEngine;
use crate::sandbox::{BrowserSandbox, ensure_private_dir_sync};
use crate::snapshot::{
    OopifFrameCapture, SnapshotCdpSource, SnapshotConfig, SnapshotEngine, SnapshotRequest,
};

/// How long Chrome receives after `SIGTERM` before the process group is killed.
const TERMINATE_GRACE: Duration = Duration::from_secs(2);
/// Browser startup handshake budget.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(20);
/// Page load event wait budget after a navigation command.
const LOAD_EVENT_TIMEOUT: Duration = Duration::from_secs(8);

/// Proxy relay the managed Chromium must use for every non-loopback connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserProxyConfig {
    /// Loopback HTTP proxy URL serving in direct or upstream-proxied mode.
    pub relay_url: String,
}

/// Static configuration of the managed Chromium engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChromiumEngineConfig {
    pub executable_path: Option<PathBuf>,
    pub extra_args: Vec<String>,
    pub engine_name: String,
    /// Expose the managed Chromium's CDP endpoint on a loopback port instead of the pipe.
    /// Enabled only by an explicit test env gate; production keeps the portless pipe.
    pub loopback_cdp: bool,
    /// Loopback relay every page-level network connection goes through when present.
    pub proxy: Option<BrowserProxyConfig>,
}

impl Default for ChromiumEngineConfig {
    fn default() -> Self {
        Self {
            executable_path: None,
            extra_args: Vec::new(),
            engine_name: "chromium".to_owned(),
            loopback_cdp: false,
            proxy: None,
        }
    }
}

/// One binary screencast frame ready to fan out to WebSocket subscribers.
#[derive(Debug, Clone)]
pub struct ScreencastFrame {
    pub session_id: String,
    pub header: ScreencastFrameHeader,
    pub bytes: Vec<u8>,
}

/// Color used for masked screenshot placeholders on sensitive pages.
const MASKED_SCREENSHOT_COLOR: [u8; 3] = [40, 44, 52];
/// Base64 JPEG solid-color placeholder sent to screencast clients on sensitive pages.
const MASKED_SCREENCAST_JPEG_BASE64: &str = "/9j/4AAQSkZJRgABAgAAAQABAAD//gAQTGF2YzYzLjI0LjEwMAD/2wBDAAg+Pkk+SVVVVVVVVWRdZGhoaGRkZGRoaGhwcHCDg4NwcHBoaHBwfHyDg4+Tj4eHg4eTk5ubm7q6srLZ2eD/////xABMAAEBAAAAAAAAAAAAAAAAAAAABwEBAQAAAAAAAAAAAAAAAAAAAgMQAQAAAAAAAAAAAAAAAAAAAAARAQAAAAAAAAAAAAAAAAAAAAD/wAARCAAQABADASIAAhEAAxEA/9oADAMBAAIRAxEAPwCVgKA//9k=";

static MASKED_SCREENCAST_JPEG: LazyLock<Vec<u8>> = LazyLock::new(|| {
    base64_decode(MASKED_SCREENCAST_JPEG_BASE64)
        .expect("embedded masked screencast JPEG must be valid base64")
});

/// Solid-color PNG bytes used when a sensitive page screenshot must never expose page pixels.
pub fn solid_color_png(width: u32, height: u32, color: [u8; 3]) -> Vec<u8> {
    let width = width.clamp(1, 2048);
    let height = height.clamp(1, 2048);
    let mut row = Vec::with_capacity(width as usize * 3 + 1);
    row.push(0);
    for _ in 0..width {
        row.extend_from_slice(&color);
    }
    let mut scanlines = Vec::with_capacity(row.len() * height as usize);
    for _ in 0..height {
        scanlines.extend_from_slice(&row);
    }
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    encoder
        .write_all(&scanlines)
        .expect("writing to an in-memory zlib encoder cannot fail");
    let compressed = encoder
        .finish()
        .expect("finishing an in-memory zlib encoder cannot fail");
    let mut png = Vec::new();
    png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    push_png_chunk(&mut png, b"IHDR", &ihdr);
    push_png_chunk(&mut png, b"IDAT", &compressed);
    push_png_chunk(&mut png, b"IEND", &[]);
    png
}

fn push_png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc = 0xFFFF_FFFFu32;
    for byte in kind.iter().chain(data.iter()) {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    out.extend_from_slice(&(!crc).to_be_bytes());
}

/// Read the pixel dimensions from a PNG IHDR chunk, returning `None` for non-PNG bytes.
fn png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 24 || &bytes[0..8] != b"\x89PNG\r\n\x1a\n" || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes(bytes[16..20].try_into().ok()?);
    let height = u32::from_be_bytes(bytes[20..24].try_into().ok()?);
    Some((width, height))
}

/// Read the pixel dimensions from a JPEG SOF segment, returning `None` for non-JPEG bytes.
fn jpeg_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return None;
    }
    let mut index = 2;
    while index < bytes.len() {
        if bytes[index] != 0xFF {
            return None;
        }
        while index < bytes.len() && bytes[index] == 0xFF {
            index += 1;
        }
        let marker = *bytes.get(index)?;
        index += 1;
        match marker {
            0x00 => return None,
            0x01 | 0xD0..=0xD7 | 0xD8 => continue,
            0xD9 | 0xDA => return None,
            _ => {}
        }
        let length_bytes = bytes.get(index..index + 2)?;
        let segment_len = usize::from(u16::from_be_bytes([length_bytes[0], length_bytes[1]]));
        if segment_len < 2 || index + segment_len > bytes.len() {
            return None;
        }
        let data = &bytes[index + 2..index + segment_len];
        let is_sof = matches!(
            marker,
            0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF
        );
        if is_sof {
            if data.len() < 5 {
                return None;
            }
            let height = u32::from(u16::from_be_bytes([data[1], data[2]]));
            let width = u32::from(u16::from_be_bytes([data[3], data[4]]));
            if width == 0 || height == 0 {
                return None;
            }
            return Some((width, height));
        }
        index += segment_len;
    }
    None
}

/// Build a solid-color masked screenshot response together with its PNG bytes.
pub fn masked_screenshot_capture(
    width: u32,
    height: u32,
    _full_page: bool,
) -> (BrowserScreenshotResponse, Vec<u8>) {
    let width = width.max(1);
    let height = height.max(1);
    let bytes = solid_color_png(width, height, MASKED_SCREENSHOT_COLOR);
    let response = BrowserScreenshotResponse {
        blob_sha256: hex::encode(Sha256::digest(&bytes)),
        mime: "image/png".to_owned(),
        width,
        height,
        action: None,
    };
    (response, bytes)
}

/// Build a solid-color masked screenshot response for a sensitive identity or payment page.
pub fn masked_screenshot_response(
    width: u32,
    height: u32,
    full_page: bool,
) -> BrowserScreenshotResponse {
    masked_screenshot_capture(width, height, full_page).0
}

/// Build the wire-aligned header for one screencast frame.
fn screencast_header(
    seq: u64,
    config: &ScreencastConfig,
    width: u32,
    height: u32,
    format: u8,
    payload_len: usize,
) -> ScreencastFrameHeader {
    ScreencastFrameHeader {
        magic: SCREENCAST_FRAME_MAGIC,
        version: SCREENCAST_FRAME_VERSION,
        flags: SCREENCAST_FRAME_FLAG_KEYFRAME,
        seq,
        width: width.max(1),
        height: height.max(1),
        dpr_x100: u16::try_from(config.dpr_x100).unwrap_or(u16::MAX),
        format,
        payload_len: u32::try_from(payload_len).unwrap_or(u32::MAX),
    }
}

/// Encode a wire-aligned binary screencast frame: 29-byte header followed by the codec payload.
pub fn build_screencast_frame(
    seq: u64,
    config: &ScreencastConfig,
    width: u32,
    height: u32,
    format: u8,
    payload: &[u8],
) -> Vec<u8> {
    let header = screencast_header(seq, config, width, height, format, payload.len());
    let mut out = Vec::with_capacity(SCREENCAST_FRAME_HEADER_LEN + payload.len());
    out.extend_from_slice(&header.encode());
    out.extend_from_slice(payload);
    out
}

/// Concrete transport used by the managed engine.
enum EngineTransport {
    Pipe(PipeTransport),
    Websocket(LoopbackWsTransport),
}

#[async_trait]
impl CdpTransport for EngineTransport {
    async fn send_frame(&self, payload: &[u8]) -> BrowserResult<()> {
        match self {
            Self::Pipe(transport) => transport.send_frame(payload).await,
            Self::Websocket(transport) => transport.send_frame(payload).await,
        }
    }

    async fn recv_frame(&self) -> BrowserResult<Option<Vec<u8>>> {
        match self {
            Self::Pipe(transport) => transport.recv_frame().await,
            Self::Websocket(transport) => transport.recv_frame().await,
        }
    }

    async fn recv_frame_into(&self, buf: &mut Vec<u8>) -> BrowserResult<bool> {
        match self {
            Self::Pipe(transport) => transport.recv_frame_into(buf).await,
            Self::Websocket(transport) => transport.recv_frame_into(buf).await,
        }
    }

    async fn close(&self) -> BrowserResult<()> {
        match self {
            Self::Pipe(transport) => transport.close().await,
            Self::Websocket(transport) => transport.close().await,
        }
    }

    fn is_open(&self) -> bool {
        match self {
            Self::Pipe(transport) => transport.is_open(),
            Self::Websocket(transport) => transport.is_open(),
        }
    }

    fn transport_name(&self) -> &'static str {
        match self {
            Self::Pipe(transport) => transport.transport_name(),
            Self::Websocket(transport) => transport.transport_name(),
        }
    }
}

type EngineClient = CdpClient<EngineTransport>;

#[derive(Debug, Clone, Copy)]
struct StoredRef {
    /// Center X coordinate in viewport CSS pixels, used for pointer actions.
    x: f64,
    /// Center Y coordinate in viewport CSS pixels, used for pointer actions.
    y: f64,
    /// Left edge X coordinate in page CSS pixels, used for `Page.captureScreenshot` clips.
    clip_x: f64,
    /// Top edge Y coordinate in page CSS pixels, used for `Page.captureScreenshot` clips.
    clip_y: f64,
    /// Bounding box width in CSS pixels.
    width: f64,
    /// Bounding box height in CSS pixels.
    height: f64,
}

#[derive(Debug, Clone)]
struct StoredSnapshot {
    snapshot_id: String,
    refs: HashMap<String, StoredRef>,
}

#[derive(Debug, Clone)]
struct SessionRuntime {
    session_id: String,
    space_id: String,
    thread_id: Option<String>,
    target_id: String,
    cdp_session_id: String,
    main_frame_id: Option<String>,
    url: String,
    title: String,
    favicon_url: Option<String>,
    muted: bool,
    loading: bool,
    discarded: bool,
    status: BrowserSessionStatus,
    generation: u64,
    snapshot: Option<StoredSnapshot>,
    last_error: Option<BrowserNavigationError>,
    /// Layout CSS zoom percentage persisted in memory for this session.
    zoom_percent: u32,
    /// CDP identifier of the new-document zoom script currently installed for this session.
    zoom_script_id: Option<String>,
    /// CDP identifier of the new-document audio mute script currently installed for this session.
    mute_script_id: Option<String>,
    created_at: i64,
    updated_at: i64,
}

impl SessionRuntime {
    fn to_browser_session(&self) -> BrowserSession {
        BrowserSession {
            session_id: self.session_id.clone(),
            space_id: self.space_id.clone(),
            thread_id: self.thread_id.clone(),
            target_id: Some(self.target_id.clone()),
            url: self.url.clone(),
            title: self.title.clone(),
            favicon_url: self.favicon_url.clone(),
            muted: self.muted,
            loading: self.loading,
            discarded: self.discarded.then_some(true),
            status: self.status,
            last_snapshot_id: self
                .snapshot
                .as_ref()
                .map(|snapshot| snapshot.snapshot_id.clone()),
            last_error: self.last_error.clone(),
            handoff: None,
            created_at: self.created_at,
            updated_at: self.updated_at,
        }
    }

    fn is_live(&self) -> bool {
        !matches!(
            self.status,
            BrowserSessionStatus::Closed | BrowserSessionStatus::Crashed
        )
    }
}

#[derive(Debug, Clone)]
struct ScreencastState {
    config: ScreencastConfig,
    seq: u64,
    capture_width: u32,
    capture_height: u32,
}

/// Derive capture dimensions from CDP screencast frame metadata and the configured DPR.
fn metadata_capture_dimensions(metadata: &Value, config: &ScreencastConfig) -> (u32, u32) {
    let device_width = metadata
        .get("deviceWidth")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let device_height = metadata
        .get("deviceHeight")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let width = if device_width > 0.0 {
        (device_width * f64::from(config.dpr_x100) / 100.0)
            .round()
            .clamp(1.0, f64::from(u32::MAX)) as u32
    } else {
        config.max_width.max(1)
    };
    let height = if device_height > 0.0 {
        (device_height * f64::from(config.dpr_x100) / 100.0)
            .round()
            .clamp(1.0, f64::from(u32::MAX)) as u32
    } else {
        config.max_height.max(1)
    };
    (width, height)
}

/// Choose the header/capture dimensions for one incoming screencast frame.
fn incoming_frame_dimensions(
    payload_dims: Option<(u32, u32)>,
    metadata: &Value,
    config: &ScreencastConfig,
    sensitive: bool,
) -> (u32, u32) {
    let fallback = metadata_capture_dimensions(metadata, config);
    if sensitive {
        return fallback;
    }
    payload_dims.unwrap_or(fallback)
}

struct SpaceRuntime {
    launch_id: String,
    profile_dir: PathBuf,
    display_mode: BrowserDisplayMode,
    executable: PathBuf,
    extra_args: Vec<String>,
    pid: u32,
    pgid: u32,
    browser_version: Option<String>,
    client: Arc<EngineClient>,
    pid_file: PathBuf,
    alive: Arc<AtomicBool>,
    exited_tx: watch::Sender<bool>,
    child: Arc<Mutex<tokio::process::Child>>,
    event_task: tokio::task::AbortHandle,
    intentional_stop: Arc<AtomicBool>,
    restarting: Arc<AtomicBool>,
}

#[derive(Debug, Clone)]
struct ActivePrompt {
    prompt_id: String,
    cdp_session_id: String,
}

#[derive(Default)]
struct EngineState {
    spaces: HashMap<String, Arc<SpaceRuntime>>,
    sessions: HashMap<String, SessionRuntime>,
    screencasts: HashMap<String, ScreencastState>,
    download_dirs: HashMap<String, PathBuf>,
    active_prompts: HashMap<String, ActivePrompt>,
    space_policies: HashMap<String, BrowserPolicy>,
    blocked_navigations: HashMap<String, String>,
}

struct TrackedDownload {
    download_id: String,
    session_id: String,
    guid: String,
    sandbox_path: String,
    received_bytes: u64,
    total_bytes: Option<u64>,
}

fn cdp_byte_count(value: Option<&Value>) -> Option<u64> {
    let value = value?;
    if let Some(unsigned) = value.as_u64() {
        return Some(unsigned);
    }
    let float = value.as_f64()?;
    if float.is_finite() && float >= 0.0 {
        Some(float.round() as u64)
    } else {
        None
    }
}

/// Map CDP `Runtime.consoleAPICalled` type names onto the wire console level.
fn console_level_from_runtime(kind: &str) -> BrowserConsoleLevel {
    match kind.trim().to_ascii_lowercase().as_str() {
        "error" | "assert" => BrowserConsoleLevel::Error,
        "warning" | "warn" => BrowserConsoleLevel::Warning,
        "debug" | "verbose" | "trace" => BrowserConsoleLevel::Debug,
        _ => BrowserConsoleLevel::Info,
    }
}

/// Map CDP `Log.entryAdded` level names onto the wire console level.
fn console_level_from_log(level: &str) -> BrowserConsoleLevel {
    match level.trim().to_ascii_lowercase().as_str() {
        "error" | "fatal" => BrowserConsoleLevel::Error,
        "warning" | "warn" => BrowserConsoleLevel::Warning,
        "verbose" | "debug" => BrowserConsoleLevel::Debug,
        _ => BrowserConsoleLevel::Info,
    }
}

/// Convert a CDP timestamp (seconds or milliseconds since epoch) into milliseconds.
fn console_timestamp_ms(value: Option<&Value>) -> i64 {
    let now = braid_core::now_ms();
    let Some(raw) = value
        .and_then(Value::as_f64)
        .filter(|raw| raw.is_finite() && *raw > 0.0)
    else {
        return now;
    };
    let millis = if raw < 10_000_000_000.0 {
        raw * 1000.0
    } else {
        raw
    };
    if millis.is_finite() && millis >= 0.0 && millis <= i64::MAX as f64 {
        millis.round() as i64
    } else {
        now
    }
}

/// Format one CDP `RemoteObject` argument into readable console text.
fn format_console_remote_object(arg: &Value) -> String {
    if let Some(value) = arg.get("value") {
        return match value {
            Value::String(text) => text.clone(),
            Value::Null => "null".to_owned(),
            Value::Bool(flag) => flag.to_string(),
            Value::Number(number) => number.to_string(),
            other => other.to_string(),
        };
    }
    if let Some(description) = arg
        .get("description")
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
    {
        return description.to_owned();
    }
    if let Some(raw) = arg.get("unserializableValue").and_then(Value::as_str) {
        return raw.to_owned();
    }
    if let Some(kind) = arg.get("type").and_then(Value::as_str) {
        return match kind {
            "undefined" => "undefined".to_owned(),
            other => other.to_owned(),
        };
    }
    String::new()
}

/// Join all `Runtime.consoleAPICalled` arguments into one redacted-later text line.
fn format_console_arguments(args: Option<&Value>) -> String {
    let Some(arguments) = args.and_then(Value::as_array) else {
        return String::new();
    };
    arguments
        .iter()
        .map(format_console_remote_object)
        .collect::<Vec<_>>()
        .join(" ")
}

/// Managed Chromium engine implementation.
#[derive(Clone)]
pub struct ChromiumEngine {
    config: ChromiumEngineConfig,
    state: Arc<Mutex<EngineState>>,
    events: broadcast::Sender<EngineEvent>,
    screencast_tx: broadcast::Sender<Arc<ScreencastFrame>>,
    ack_permits: Arc<tokio::sync::Semaphore>,
}

impl Default for ChromiumEngine {
    fn default() -> Self {
        Self::new(ChromiumEngineConfig::default())
    }
}

impl std::fmt::Debug for ChromiumEngine {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ChromiumEngine")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

/// Launch arguments that would bypass the host relay if accepted from caller extra arguments.
fn is_network_override_arg(arg: &str) -> bool {
    let name = arg
        .trim_start_matches('-')
        .split('=')
        .next()
        .unwrap_or_default();
    matches!(
        name,
        "proxy-server"
            | "proxy-bypass-list"
            | "no-proxy-server"
            | "proxy-pac-url"
            | "proxy-auto-detect"
            | "host-resolver-rules"
            | "disable-quic"
            | "force-webrtc-ip-handling-policy"
            | "dns-prefetch-disable"
            | "disable-background-networking"
    )
}

fn send_session_updated(
    events: &broadcast::Sender<EngineEvent>,
    space_id: &str,
    session_id: String,
    url: String,
    title: String,
    favicon_url: Option<String>,
    loading: bool,
) {
    let _ = events.send(EngineEvent::SessionUpdated {
        session_id,
        space_id: space_id.to_owned(),
        url,
        title,
        favicon_url,
        loading: Some(loading),
    });
}

impl ChromiumEngine {
    /// Create an engine with the supplied configuration.
    pub fn new(config: ChromiumEngineConfig) -> Self {
        let (events, _) = broadcast::channel(512);
        let (screencast_tx, _) = broadcast::channel(16);
        Self {
            config,
            state: Arc::new(Mutex::new(EngineState::default())),
            events,
            screencast_tx,
            ack_permits: Arc::new(tokio::sync::Semaphore::new(
                SCREENCAST_MAX_FRAMES_IN_FLIGHT as usize,
            )),
        }
    }

    /// Reference to the static engine configuration.
    pub fn config(&self) -> &ChromiumEngineConfig {
        &self.config
    }

    /// Subscribe to binary screencast frames emitted by every active session.
    pub fn subscribe_screencast(&self) -> broadcast::Receiver<Arc<ScreencastFrame>> {
        self.screencast_tx.subscribe()
    }

    /// Baseline launch arguments for an isolated managed Chromium process.
    ///
    /// Chrome 136+ ignores remote debugging flags for the default profile, so a dedicated
    /// `--user-data-dir` is mandatory. `--app` is intentionally never passed so the native window
    /// keeps its address bar and TLS lock icon.
    pub fn build_launch_args(profile_dir: &Path, display_mode: BrowserDisplayMode) -> Vec<String> {
        let mut args = vec![
            format!("--user-data-dir={}", profile_dir.display()),
            "--remote-debugging-pipe".to_owned(),
            "--no-first-run".to_owned(),
            "--no-default-browser-check".to_owned(),
            "--password-store=basic".to_owned(),
            "--use-mock-keychain".to_owned(),
            "--disable-search-engine-choice-screen".to_owned(),
            "--disable-sync".to_owned(),
            "--disable-background-timer-throttling".to_owned(),
            "--disable-renderer-backgrounding".to_owned(),
            "--disable-backgrounding-occluded-windows".to_owned(),
        ];
        if display_mode == BrowserDisplayMode::Headless {
            args.push("--headless=new".to_owned());
            // Headless Chrome's compositor defaults to 1x even under device emulation, so force a
            // 3x surface that supports up to 3x DPR while emulation still requests the client DPR.
            args.push("--force-device-scale-factor=3".to_owned());
        }
        args
    }

    /// Append caller launch overrides and the non-bypassable proxy flags.
    ///
    /// Network-related caller arguments are refused so a launch request can never replace the
    /// host relay or re-enable a direct path.
    pub fn append_launch_overrides(
        args: &mut Vec<String>,
        extra_args: &[String],
        proxy: Option<&BrowserProxyConfig>,
    ) {
        for arg in extra_args.iter().filter(|arg| {
            !arg.starts_with("--user-data-dir") && !arg.starts_with("--remote-debugging-port")
        }) {
            if arg == "--app" || arg.starts_with("--app=") {
                continue;
            }
            if is_network_override_arg(arg) {
                continue;
            }
            args.push(arg.clone());
        }
        if let Some(proxy) = proxy {
            args.push(format!("--proxy-server={}", proxy.relay_url));
            args.push("--proxy-bypass-list=localhost;127.0.0.1;[::1]".to_owned());
            args.push("--disable-quic".to_owned());
            args.push("--force-webrtc-ip-handling-policy=disable_non_proxied_udp".to_owned());
            args.push("--dns-prefetch-disable".to_owned());
            args.push("--disable-background-networking".to_owned());
        }
    }

    /// Replace the pipe transport arguments with a loopback CDP port for test automation.
    ///
    /// Chrome rejects cross-origin DevTools clients unless their origin is allowed, so the wildcard
    /// `--remote-allow-origins=*` accompanies the ephemeral (`0`) port. This is only applied behind
    /// the explicit loopback test gate and never in production.
    pub fn apply_loopback_cdp_args(args: &mut Vec<String>) {
        args.retain(|arg| arg != "--remote-debugging-pipe");
        args.push("--remote-debugging-port=0".to_owned());
        args.push("--remote-allow-origins=*".to_owned());
    }

    /// Reconfigure a running screencast with new viewport/quality settings.
    pub async fn reconfigure_screencast(
        &self,
        session_id: &str,
        config: &ScreencastConfig,
    ) -> BrowserResult<()> {
        let active = {
            let state = self.state.lock().await;
            state.screencasts.contains_key(session_id)
        };
        if !active {
            return Err(BrowserError::NotFound(format!(
                "active screencast for session `{session_id}`"
            )));
        }
        self.stop_screencast(session_id).await?;
        self.start_screencast(session_id, config).await
    }

    async fn active_session(
        &self,
        session_id: &str,
    ) -> BrowserResult<(Arc<SpaceRuntime>, SessionRuntime)> {
        let (space, session) = {
            let state = self.state.lock().await;
            let session =
                state.sessions.get(session_id).cloned().ok_or_else(|| {
                    BrowserError::NotFound(format!("browser session `{session_id}`"))
                })?;
            if !session.is_live() {
                return Err(BrowserError::SessionClosed);
            }
            let space = state
                .spaces
                .get(&session.space_id)
                .cloned()
                .ok_or(BrowserError::SessionClosed)?;
            (space, session)
        };
        if !space.alive.load(Ordering::Acquire) {
            return Err(BrowserError::SessionClosed);
        }
        Ok((space, session))
    }

    async fn start_process(
        &self,
        space_id: String,
        profile_dir: PathBuf,
        display_mode: BrowserDisplayMode,
        executable: PathBuf,
        extra_args: Vec<String>,
    ) -> BrowserResult<Arc<SpaceRuntime>> {
        ensure_private_dir_sync(&profile_dir)?;
        cleanup_profile_orphan(&profile_dir).await;
        let launch_id = Uuid::now_v7().to_string();
        let pid_file = profile_dir.join(".braid-chrome.pid");

        let loopback_cdp = self.config.loopback_cdp;
        let mut args = Self::build_launch_args(&profile_dir, display_mode);
        #[cfg(not(unix))]
        {
            args.retain(|arg| arg != "--remote-debugging-pipe");
            args.push("--remote-debugging-port=0".to_owned());
            if loopback_cdp {
                args.push("--remote-allow-origins=*".to_owned());
            }
        }
        #[cfg(unix)]
        if loopback_cdp {
            Self::apply_loopback_cdp_args(&mut args);
        }
        Self::append_launch_overrides(&mut args, &extra_args, self.config.proxy.as_ref());

        let (transport, mut child) =
            spawn_browser(&executable, &args, &profile_dir, loopback_cdp).await?;
        let pid = child.id().ok_or_else(|| {
            BrowserError::Internal("spawned browser has no process id".to_owned())
        })?;
        let pgid = pid;
        let launch_record = json!({
            "pid": pid,
            "pgid": pgid,
            "launch_id": launch_id,
            "profile_dir": profile_dir.display().to_string(),
            "started_at_ms": braid_core::now_ms(),
        });
        let _ = tokio::fs::write(&pid_file, serde_json::to_vec(&launch_record)?).await;
        restrict_file_permissions(&pid_file);

        let stderr_task = child.stderr.take().map(|stderr| {
            tokio::spawn(async move {
                let reader = tokio::io::BufReader::new(stderr);
                let mut lines = reader.lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    tracing::debug!(target: "braid_browser::chrome", "{line}");
                }
            })
        });

        let client = Arc::new(EngineClient::new(Arc::new(transport)));
        let version_result =
            tokio::time::timeout(HANDSHAKE_TIMEOUT, client.browser_version()).await;
        let browser_version = match version_result {
            Ok(Ok(value)) => value
                .get("product")
                .and_then(Value::as_str)
                .or_else(|| value.get("userAgent").and_then(Value::as_str))
                .map(str::to_owned),
            Ok(Err(error)) => {
                terminate_spawned_child(&mut child, pid).await;
                let _ = tokio::fs::remove_file(&pid_file).await;
                return Err(BrowserError::Cdp(format!(
                    "browser handshake failed: {error}"
                )));
            }
            Err(_) => {
                terminate_spawned_child(&mut child, pid).await;
                let _ = tokio::fs::remove_file(&pid_file).await;
                return Err(BrowserError::Cdp("browser handshake timed out".to_owned()));
            }
        };
        let alive = Arc::new(AtomicBool::new(true));
        let (exited_tx, _) = watch::channel(false);
        let intentional_stop = Arc::new(AtomicBool::new(false));
        let restarting = Arc::new(AtomicBool::new(false));
        let child_handle = Arc::new(Mutex::new(child));

        let event_task = self.spawn_event_listener(
            space_id.clone(),
            Arc::clone(&client),
            Arc::clone(&self.state),
            self.screencast_tx.clone(),
            Arc::clone(&self.ack_permits),
            self.events.clone(),
        );
        let runtime = Arc::new(SpaceRuntime {
            launch_id: launch_id.clone(),
            profile_dir: profile_dir.clone(),
            display_mode,
            executable,
            extra_args,
            pid,
            pgid,
            browser_version: browser_version.clone(),
            client: Arc::clone(&client),
            pid_file: pid_file.clone(),
            alive: Arc::clone(&alive),
            exited_tx: exited_tx.clone(),
            child: Arc::clone(&child_handle),
            event_task: event_task.abort_handle(),
            intentional_stop: Arc::clone(&intentional_stop),
            restarting: Arc::clone(&restarting),
        });
        {
            let mut state = self.state.lock().await;
            state.spaces.insert(space_id.clone(), Arc::clone(&runtime));
        }
        let _ = client
            .send_command(
                "Target.setDiscoverTargets",
                json!({ "discover": true }),
                None,
            )
            .await;

        let waiter_state = Arc::clone(&self.state);
        let waiter_events = self.events.clone();
        let waiter_space_id = space_id.clone();
        let waiter_launch_id = launch_id;
        tokio::spawn(async move {
            let status = loop {
                let next = {
                    let mut child = child_handle.lock().await;
                    child.try_wait()
                };
                match next {
                    Ok(Some(status)) => break Some(status),
                    Ok(None) => tokio::time::sleep(Duration::from_millis(50)).await,
                    Err(_) => break None,
                }
            };
            alive.store(false, Ordering::Release);
            let _ = tokio::fs::remove_file(&pid_file).await;
            let is_restarting = restarting.load(Ordering::Acquire);
            let is_intentional = intentional_stop.load(Ordering::Acquire);
            if !is_restarting {
                let mut closed_sessions = Vec::new();
                {
                    let mut state = waiter_state.lock().await;
                    if state
                        .spaces
                        .get(&waiter_space_id)
                        .is_some_and(|space| space.launch_id == waiter_launch_id)
                    {
                        state.spaces.remove(&waiter_space_id);
                    }
                    for (session_id, session) in state.sessions.iter_mut() {
                        if session.space_id == waiter_space_id && session.is_live() {
                            session.status = if is_intentional {
                                BrowserSessionStatus::Closed
                            } else {
                                BrowserSessionStatus::Crashed
                            };
                            session.updated_at = braid_core::now_ms();
                            closed_sessions.push(session_id.clone());
                        }
                    }
                    let stale_screecasts: Vec<String> = state
                        .screencasts
                        .keys()
                        .filter(|session_id| {
                            state
                                .sessions
                                .get(*session_id)
                                .is_none_or(|session| session.space_id == waiter_space_id)
                        })
                        .cloned()
                        .collect();
                    for session_id in stale_screecasts {
                        state.screencasts.remove(&session_id);
                    }
                }
                let exit_code = status.and_then(|status| status.code());
                let _ = waiter_events.send(EngineEvent::ProcessExited {
                    space_id: waiter_space_id.clone(),
                    code: exit_code,
                });
                for session_id in closed_sessions {
                    let _ = waiter_events.send(EngineEvent::SessionClosed {
                        session_id,
                        space_id: waiter_space_id.clone(),
                        crashed: !is_intentional,
                    });
                }
            }
            let _ = exited_tx.send_replace(true);
            if let Some(stderr_task) = stderr_task {
                stderr_task.abort();
            }
        });
        Ok(runtime)
    }

    async fn close_live_target_session(
        state: &Mutex<EngineState>,
        space_id: &str,
        target_id: &str,
    ) -> Option<String> {
        let mut guard = state.lock().await;
        let mut closed = None;
        for (session_id, session) in guard.sessions.iter_mut() {
            if session.space_id == space_id && session.target_id == target_id && session.is_live() {
                session.status = BrowserSessionStatus::Closed;
                session.updated_at = braid_core::now_ms();
                closed = Some(session_id.clone());
                break;
            }
        }
        if let Some(session_id) = &closed {
            guard.screencasts.remove(session_id);
        }
        closed
    }

    fn spawn_event_listener(
        &self,
        space_id: String,
        client: Arc<EngineClient>,
        state: Arc<Mutex<EngineState>>,
        screencast_tx: broadcast::Sender<Arc<ScreencastFrame>>,
        ack_permits: Arc<tokio::sync::Semaphore>,
        engine_events: broadcast::Sender<EngineEvent>,
    ) -> tokio::task::JoinHandle<()> {
        let mut events = client.subscribe_events();
        tokio::spawn(async move {
            let mut pending_network: HashMap<String, BrowserNetworkEntry> = HashMap::new();
            let mut active_downloads: HashMap<String, TrackedDownload> = HashMap::new();
            let mut denied_downloads: HashSet<String> = HashSet::new();
            loop {
                let event = match events.recv().await {
                    Ok(event) => event,
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                };
                let Some(method) = event.method.as_deref() else {
                    continue;
                };
                match method {
                    "Target.targetDestroyed" => {
                        let Some(target_id) = event
                            .params
                            .as_ref()
                            .and_then(|params| params.get("targetId"))
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                        else {
                            continue;
                        };
                        let closed =
                            Self::close_live_target_session(&state, &space_id, &target_id).await;
                        let _ = engine_events.send(EngineEvent::TargetDestroyed {
                            space_id: space_id.clone(),
                            session_id: closed.clone(),
                            target_id,
                        });
                        if let Some(session_id) = closed {
                            let _ = engine_events.send(EngineEvent::SessionClosed {
                                session_id,
                                space_id: space_id.clone(),
                                crashed: false,
                            });
                        }
                    }
                    "Target.detachedFromTarget" => {
                        let Some(target_id) = event
                            .params
                            .as_ref()
                            .and_then(|params| params.get("targetId"))
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                        else {
                            continue;
                        };
                        let closed =
                            Self::close_live_target_session(&state, &space_id, &target_id).await;
                        if let Some(session_id) = closed {
                            let _ = engine_events.send(EngineEvent::SessionClosed {
                                session_id,
                                space_id: space_id.clone(),
                                crashed: false,
                            });
                        }
                    }
                    "Target.targetInfoChanged" => {
                        let Some(info) = event
                            .params
                            .as_ref()
                            .and_then(|params| params.get("targetInfo"))
                        else {
                            continue;
                        };
                        let target_id = info.get("targetId").and_then(Value::as_str);
                        let title = info
                            .get("title")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned();
                        let url = info.get("url").and_then(Value::as_str).map(str::to_owned);
                        if url
                            .as_deref()
                            .is_some_and(|url| url.starts_with("chrome-error://"))
                        {
                            continue;
                        }
                        let mut updated = None;
                        {
                            let mut guard = state.lock().await;
                            let policy = guard.space_policies.get(&space_id).cloned();
                            let url_blocked = url.as_deref().is_some_and(|url| {
                                policy.is_some_and(|policy| {
                                    PolicyEngine::new()
                                        .evaluate_url(
                                            &policy,
                                            url,
                                            BrowserActionPermission::ExecuteUrl,
                                        )
                                        .decision
                                        == PolicyDecision::Deny
                                })
                            });
                            if let Some(target_id) = target_id {
                                for (session_id, session) in guard.sessions.iter_mut() {
                                    if session.space_id == space_id
                                        && session.target_id == target_id
                                        && session.is_live()
                                    {
                                        if let Some(url) = &url
                                            && !url.is_empty()
                                            && !url_blocked
                                        {
                                            session.url = url.clone();
                                        }
                                        if !title.is_empty() && !url_blocked {
                                            session.title = title.clone();
                                        }
                                        session.updated_at = braid_core::now_ms();
                                        updated = Some((
                                            session_id.clone(),
                                            session.url.clone(),
                                            session.title.clone(),
                                            session.favicon_url.clone(),
                                            session.loading,
                                        ));
                                        break;
                                    }
                                }
                            }
                        }
                        if let Some((session_id, url, title, favicon_url, loading)) = updated {
                            send_session_updated(
                                &engine_events,
                                &space_id,
                                session_id,
                                url,
                                title,
                                favicon_url,
                                loading,
                            );
                        }
                    }
                    "Page.frameNavigated" => {
                        let Some(frame) =
                            event.params.as_ref().and_then(|params| params.get("frame"))
                        else {
                            continue;
                        };
                        if frame.get("parentId").and_then(Value::as_str).is_some() {
                            continue;
                        }
                        let Some(url) = frame.get("url").and_then(Value::as_str) else {
                            continue;
                        };
                        if url.starts_with("chrome-error://") {
                            continue;
                        }
                        let frame_id = frame.get("id").and_then(Value::as_str).map(str::to_owned);
                        let cdp_session = event.session_id.clone();
                        let mut updated = None;
                        {
                            let mut guard = state.lock().await;
                            let policy = guard.space_policies.get(&space_id).cloned();
                            if policy.is_some_and(|policy| {
                                PolicyEngine::new()
                                    .evaluate_url(&policy, url, BrowserActionPermission::ExecuteUrl)
                                    .decision
                                    == PolicyDecision::Deny
                            }) {
                                continue;
                            }
                            for (session_id, session) in guard.sessions.iter_mut() {
                                if session.space_id == space_id
                                    && cdp_session.as_deref()
                                        == Some(session.cdp_session_id.as_str())
                                    && session.is_live()
                                {
                                    if frame_id.is_some() {
                                        session.main_frame_id = frame_id.clone();
                                    }
                                    if session.url != url {
                                        session.favicon_url = None;
                                    }
                                    session.url = url.to_owned();
                                    session.updated_at = braid_core::now_ms();
                                    updated = Some((
                                        session_id.clone(),
                                        session.url.clone(),
                                        session.title.clone(),
                                        session.favicon_url.clone(),
                                        session.loading,
                                    ));
                                    break;
                                }
                            }
                        }
                        if let Some((session_id, url, title, favicon_url, loading)) = updated {
                            send_session_updated(
                                &engine_events,
                                &space_id,
                                session_id,
                                url,
                                title,
                                favicon_url,
                                loading,
                            );
                        }
                    }
                    "Page.frameStartedLoading" => {
                        let frame_id = event
                            .params
                            .as_ref()
                            .and_then(|params| params.get("frameId"))
                            .and_then(Value::as_str);
                        let cdp_session = event.session_id.clone();
                        let mut updated = None;
                        {
                            let mut guard = state.lock().await;
                            for (session_id, session) in guard.sessions.iter_mut() {
                                if session.space_id == space_id
                                    && cdp_session.as_deref()
                                        == Some(session.cdp_session_id.as_str())
                                    && session.is_live()
                                {
                                    let is_main = match (&session.main_frame_id, frame_id) {
                                        (Some(main), Some(incoming)) => main == incoming,
                                        _ => true,
                                    };
                                    if is_main && !session.loading {
                                        session.loading = true;
                                        session.updated_at = braid_core::now_ms();
                                        updated = Some((
                                            session_id.clone(),
                                            session.url.clone(),
                                            session.title.clone(),
                                            session.favicon_url.clone(),
                                        ));
                                    }
                                    break;
                                }
                            }
                        }
                        if let Some((session_id, url, title, favicon_url)) = updated {
                            send_session_updated(
                                &engine_events,
                                &space_id,
                                session_id,
                                url,
                                title,
                                favicon_url,
                                true,
                            );
                        }
                    }
                    "Page.frameStoppedLoading" => {
                        let frame_id = event
                            .params
                            .as_ref()
                            .and_then(|params| params.get("frameId"))
                            .and_then(Value::as_str);
                        let Some(cdp_session) = event.session_id.clone() else {
                            continue;
                        };
                        let matched = {
                            let mut guard = state.lock().await;
                            let mut found = None;
                            for (session_id, session) in guard.sessions.iter_mut() {
                                if session.space_id == space_id
                                    && session.cdp_session_id == cdp_session
                                    && session.is_live()
                                {
                                    let is_main = match (&session.main_frame_id, frame_id) {
                                        (Some(main), Some(incoming)) => main == incoming,
                                        _ => true,
                                    };
                                    if is_main {
                                        session.loading = false;
                                        session.updated_at = braid_core::now_ms();
                                        found = Some((
                                            session_id.clone(),
                                            session.url.clone(),
                                            session.title.clone(),
                                            session.favicon_url.clone(),
                                        ));
                                    }
                                    break;
                                }
                            }
                            found
                        };
                        if let Some((session_id, fallback_url, fallback_title, fallback_favicon)) =
                            matched
                        {
                            let meta_client = Arc::clone(&client);
                            let meta_state = Arc::clone(&state);
                            let meta_events = engine_events.clone();
                            let meta_space_id = space_id.clone();
                            tokio::spawn(async move {
                                let metadata =
                                    refresh_session_metadata(&meta_client, &cdp_session).await;
                                let (url, title, favicon_url) =
                                    if let Some((url, title, favicon)) = metadata {
                                        let mut guard = meta_state.lock().await;
                                        let url_blocked = guard
                                            .space_policies
                                            .get(&meta_space_id)
                                            .is_some_and(|policy| {
                                                PolicyEngine::new()
                                                    .evaluate_url(
                                                        policy,
                                                        &url,
                                                        BrowserActionPermission::ExecuteUrl,
                                                    )
                                                    .decision
                                                    == PolicyDecision::Deny
                                            });
                                        if let Some(session) = guard.sessions.get_mut(&session_id)
                                            && session.is_live()
                                        {
                                            let chrome_error = url.starts_with("chrome-error://");
                                            let skip_url = chrome_error || url_blocked;
                                            if !url.is_empty() && !skip_url {
                                                session.url = url.clone();
                                            }
                                            if !title.is_empty() && !skip_url {
                                                session.title = title.clone();
                                            }
                                            if favicon.is_some() && !skip_url {
                                                session.favicon_url = favicon.clone();
                                            }
                                            session.loading = false;
                                            session.updated_at = braid_core::now_ms();
                                            (
                                                session.url.clone(),
                                                session.title.clone(),
                                                session.favicon_url.clone(),
                                            )
                                        } else {
                                            (url, title, favicon)
                                        }
                                    } else {
                                        (fallback_url, fallback_title, fallback_favicon)
                                    };
                                send_session_updated(
                                    &meta_events,
                                    &meta_space_id,
                                    session_id,
                                    url,
                                    title,
                                    favicon_url,
                                    false,
                                );
                            });
                        }
                    }
                    "Page.screencastFrame" => {
                        let Some(params) = event.params.as_ref() else {
                            continue;
                        };
                        let Some(cdp_session) = event.session_id.clone() else {
                            continue;
                        };
                        let frame_session_id =
                            params.get("sessionId").and_then(Value::as_i64).unwrap_or(0);
                        let encoded = params
                            .get("data")
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        let metadata = params.get("metadata").cloned().unwrap_or(Value::Null);
                        let our_session = {
                            let guard = state.lock().await;
                            guard
                                .sessions
                                .values()
                                .find(|session| {
                                    session.space_id == space_id
                                        && session.cdp_session_id == cdp_session
                                })
                                .map(|session| (session.session_id.clone(), session.url.clone()))
                        };
                        if let Some((session_id, session_url)) = our_session {
                            let sensitive = PolicyEngine::new().is_sensitive_host(&session_url);
                            // Sensitive pages never leak raw pixels into the frame broadcaster.
                            let payload = if sensitive {
                                Ok(MASKED_SCREENCAST_JPEG.clone())
                            } else {
                                base64_decode(encoded)
                            };
                            let screencast_state = {
                                let mut guard = state.lock().await;
                                guard.screencasts.get_mut(&session_id).map(|screencast| {
                                    // Prefer the actual payload dimensions so anomalous CDP
                                    // metadata cannot corrupt the frame header. Masked sensitive
                                    // frames keep the metadata-derived dimensions because the
                                    // placeholder payload is a fixed-size solid color.
                                    let payload_dims = if sensitive {
                                        None
                                    } else {
                                        payload
                                            .as_ref()
                                            .ok()
                                            .and_then(|bytes| jpeg_dimensions(bytes))
                                    };
                                    let (width, height) = incoming_frame_dimensions(
                                        payload_dims,
                                        &metadata,
                                        &screencast.config,
                                        sensitive,
                                    );
                                    screencast.seq = screencast.seq.saturating_add(1);
                                    screencast.capture_width = width;
                                    screencast.capture_height = height;
                                    (screencast.config, screencast.seq, width, height)
                                })
                            };
                            if let Some((config, seq, width, height)) = screencast_state
                                && let Ok(payload) = payload
                            {
                                let bytes = build_screencast_frame(
                                    seq,
                                    &config,
                                    width,
                                    height,
                                    SCREENCAST_FRAME_FORMAT_JPEG,
                                    &payload,
                                );
                                let header = screencast_header(
                                    seq,
                                    &config,
                                    width,
                                    height,
                                    SCREENCAST_FRAME_FORMAT_JPEG,
                                    payload.len(),
                                );
                                let _ = screencast_tx.send(Arc::new(ScreencastFrame {
                                    session_id: session_id.clone(),
                                    header,
                                    bytes,
                                }));

                                // After the live JPEG frame settles, capture one lossless PNG
                                // snapshot if no newer live frame arrived meanwhile.
                                if !sensitive
                                    && let Ok(handle) = tokio::runtime::Handle::try_current()
                                {
                                    let png_state = Arc::clone(&state);
                                    let png_client = Arc::clone(&client);
                                    let png_tx = screencast_tx.clone();
                                    let png_session_id = session_id.clone();
                                    let png_cdp_session = cdp_session.clone();
                                    handle.spawn(async move {
                                        tokio::time::sleep(Duration::from_millis(140)).await;
                                        let still_active = {
                                            let guard = png_state.lock().await;
                                            let sensitive_now = guard
                                                .sessions
                                                .get(&png_session_id)
                                                .is_some_and(|session| {
                                                    PolicyEngine::new()
                                                        .is_sensitive_host(&session.url)
                                                });
                                            !sensitive_now
                                                && guard
                                                    .screencasts
                                                    .get(&png_session_id)
                                                    .is_some_and(|screencast| screencast.seq == seq)
                                        };
                                        if !still_active {
                                            return;
                                        }
                                        let Ok(result) = png_client
                                            .send_command(
                                                "Page.captureScreenshot",
                                                build_screenshot_params(false, None),
                                                Some(&png_cdp_session),
                                            )
                                            .await
                                        else {
                                            return;
                                        };
                                        let Some(encoded) =
                                            result.get("data").and_then(Value::as_str)
                                        else {
                                            return;
                                        };
                                        let Ok(png) = base64_decode(encoded) else {
                                            return;
                                        };
                                        let png_dims = png_dimensions(&png);
                                        let frame = {
                                            let mut guard = png_state.lock().await;
                                            if guard.sessions.get(&png_session_id).is_some_and(
                                                |session| {
                                                    PolicyEngine::new()
                                                        .is_sensitive_host(&session.url)
                                                },
                                            ) {
                                                None
                                            } else if let Some(screencast) =
                                                guard.screencasts.get_mut(&png_session_id)
                                            {
                                                if screencast.seq != seq {
                                                    None
                                                } else {
                                                    let config = screencast.config;
                                                    let width = png_dims
                                                        .map(|(width, _)| width)
                                                        .or_else(|| {
                                                            (screencast.capture_width > 0)
                                                                .then_some(screencast.capture_width)
                                                        })
                                                        .unwrap_or(config.max_width.max(1));
                                                    let height = png_dims
                                                        .map(|(_, height)| height)
                                                        .or_else(|| {
                                                            (screencast.capture_height > 0)
                                                                .then_some(
                                                                    screencast.capture_height,
                                                                )
                                                        })
                                                        .unwrap_or(config.max_height.max(1));
                                                    screencast.seq =
                                                        screencast.seq.saturating_add(1);
                                                    let png_seq = screencast.seq;
                                                    let bytes = build_screencast_frame(
                                                        png_seq,
                                                        &config,
                                                        width,
                                                        height,
                                                        SCREENCAST_FRAME_FORMAT_PNG,
                                                        &png,
                                                    );
                                                    let header = screencast_header(
                                                        png_seq,
                                                        &config,
                                                        width,
                                                        height,
                                                        SCREENCAST_FRAME_FORMAT_PNG,
                                                        png.len(),
                                                    );
                                                    Some((header, bytes))
                                                }
                                            } else {
                                                None
                                            }
                                        };
                                        if let Some((header, bytes)) = frame {
                                            let _ = png_tx.send(Arc::new(ScreencastFrame {
                                                session_id: png_session_id,
                                                header,
                                                bytes,
                                            }));
                                        }
                                    });
                                }
                            }
                        }
                        let ack_client = Arc::clone(&client);
                        let ack_permits = Arc::clone(&ack_permits);
                        tokio::spawn(async move {
                            let Ok(_permit) = ack_permits.acquire_owned().await else {
                                return;
                            };
                            let _ = ack_client
                                .send_command(
                                    "Page.screencastFrameAck",
                                    json!({ "sessionId": frame_session_id }),
                                    Some(&cdp_session),
                                )
                                .await;
                        });
                    }
                    "Fetch.requestPaused" => {
                        let Some(params) = event.params.as_ref() else {
                            continue;
                        };
                        let Some(request_id) = params.get("requestId").and_then(Value::as_str)
                        else {
                            continue;
                        };
                        let Some(url) = params
                            .get("request")
                            .and_then(|request| request.get("url"))
                            .and_then(Value::as_str)
                        else {
                            continue;
                        };
                        let Some(cdp_session) = event.session_id.clone() else {
                            continue;
                        };
                        let (session_id, policy) = {
                            let guard = state.lock().await;
                            let session_id = guard
                                .sessions
                                .values()
                                .find(|session| {
                                    session.space_id == space_id
                                        && session.cdp_session_id == cdp_session
                                        && session.is_live()
                                })
                                .map(|session| session.session_id.clone());
                            (session_id, guard.space_policies.get(&space_id).cloned())
                        };
                        let denied = policy.as_ref().is_some_and(|policy| {
                            let evaluation = PolicyEngine::new().evaluate_url(
                                policy,
                                url,
                                BrowserActionPermission::ExecuteUrl,
                            );
                            evaluation.decision == PolicyDecision::Deny
                        });
                        if denied {
                            if let Some(session_id) = session_id {
                                let mut guard = state.lock().await;
                                guard.blocked_navigations.insert(session_id, url.to_owned());
                            }
                            let _ = client
                                .send_command(
                                    "Fetch.failRequest",
                                    json!({
                                        "requestId": request_id,
                                        "errorReason": "BlockedByClient"
                                    }),
                                    Some(&cdp_session),
                                )
                                .await;
                        } else {
                            let _ = client
                                .send_command(
                                    "Fetch.continueRequest",
                                    json!({ "requestId": request_id }),
                                    Some(&cdp_session),
                                )
                                .await;
                        }
                    }
                    "Network.requestWillBeSent" => {
                        let Some(params) = event.params.as_ref() else {
                            continue;
                        };
                        let Some(request_id) = params.get("requestId").and_then(Value::as_str)
                        else {
                            continue;
                        };
                        let Some(request) = params.get("request").and_then(Value::as_object) else {
                            continue;
                        };
                        let Some(url) = request.get("url").and_then(Value::as_str) else {
                            continue;
                        };
                        if !url.starts_with("http://") && !url.starts_with("https://") {
                            continue;
                        }
                        let cdp_session = event.session_id.clone();
                        let our_session_id = {
                            let guard = state.lock().await;
                            guard
                                .sessions
                                .values()
                                .find(|session| {
                                    session.space_id == space_id
                                        && cdp_session.as_deref()
                                            == Some(session.cdp_session_id.as_str())
                                })
                                .map(|session| session.session_id.clone())
                        };
                        let Some(session_id) = our_session_id else {
                            continue;
                        };
                        let method = request
                            .get("method")
                            .and_then(Value::as_str)
                            .unwrap_or("GET")
                            .to_owned();
                        let resource_type = params
                            .get("type")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned();
                        let mut headers = BTreeMap::new();
                        if let Some(map) = request.get("headers").and_then(Value::as_object) {
                            for (name, value) in map {
                                if let Some(value) = value.as_str() {
                                    headers.insert(name.clone(), value.to_owned());
                                }
                            }
                        }
                        let now = braid_core::now_ms();
                        let key =
                            format!("{}:{request_id}", cdp_session.clone().unwrap_or_default());
                        if let Some(existing) = pending_network.get_mut(&key) {
                            existing.url = url.to_owned();
                            existing.method = method;
                            existing.resource_type = resource_type;
                            existing.redacted_headers = headers;
                            existing.started_at = now;
                            existing.status = None;
                            existing.status_text = None;
                            existing.mime_type = None;
                            existing.failed = false;
                            existing.failure_reason = None;
                            existing.duration_ms = None;
                        } else {
                            pending_network.insert(
                                key,
                                BrowserNetworkEntry {
                                    request_id: request_id.to_owned(),
                                    session_id,
                                    url: url.to_owned(),
                                    method,
                                    resource_type,
                                    status: None,
                                    status_text: None,
                                    mime_type: None,
                                    started_at: now,
                                    duration_ms: None,
                                    failed: false,
                                    failure_reason: None,
                                    redacted_headers: headers,
                                },
                            );
                        }
                    }
                    "Network.responseReceived" => {
                        let Some(params) = event.params.as_ref() else {
                            continue;
                        };
                        let Some(request_id) = params.get("requestId").and_then(Value::as_str)
                        else {
                            continue;
                        };
                        let Some(response) = params.get("response").and_then(Value::as_object)
                        else {
                            continue;
                        };
                        let key = format!(
                            "{}:{request_id}",
                            event.session_id.clone().unwrap_or_default()
                        );
                        if let Some(entry) = pending_network.get_mut(&key) {
                            entry.status = response
                                .get("status")
                                .and_then(Value::as_u64)
                                .and_then(|status| u16::try_from(status).ok());
                            entry.status_text = response
                                .get("statusText")
                                .and_then(Value::as_str)
                                .map(str::to_owned);
                            entry.mime_type = response
                                .get("mimeType")
                                .and_then(Value::as_str)
                                .map(str::to_owned);
                            if let Some(map) = response.get("headers").and_then(Value::as_object) {
                                for (name, value) in map {
                                    if let Some(value) = value.as_str() {
                                        entry
                                            .redacted_headers
                                            .insert(name.clone(), value.to_owned());
                                    }
                                }
                            }
                        }
                    }
                    "Network.loadingFailed" | "Network.loadingFinished" => {
                        let Some(params) = event.params.as_ref() else {
                            continue;
                        };
                        let Some(request_id) = params.get("requestId").and_then(Value::as_str)
                        else {
                            continue;
                        };
                        let key = format!(
                            "{}:{request_id}",
                            event.session_id.clone().unwrap_or_default()
                        );
                        let Some(mut entry) = pending_network.remove(&key) else {
                            continue;
                        };
                        let now = braid_core::now_ms();
                        entry.duration_ms =
                            Some((now.saturating_sub(entry.started_at)).max(0) as u64);
                        if method == "Network.loadingFailed" {
                            entry.failed = true;
                            entry.failure_reason = params
                                .get("errorText")
                                .and_then(Value::as_str)
                                .map(str::to_owned);
                        }
                        let _ = engine_events.send(EngineEvent::NetworkEntry {
                            entry: Box::new(entry),
                        });
                    }
                    "Page.javascriptDialogOpening" => {
                        let Some(params) = event.params.as_ref() else {
                            continue;
                        };
                        let Some(cdp_session) = event.session_id.clone() else {
                            continue;
                        };
                        let target = {
                            let guard = state.lock().await;
                            guard
                                .sessions
                                .values()
                                .find(|session| {
                                    session.space_id == space_id
                                        && session.cdp_session_id == cdp_session
                                        && session.is_live()
                                })
                                .map(|session| (session.session_id.clone(), session.url.clone()))
                        };
                        let Some((session_id, session_url)) = target else {
                            continue;
                        };
                        let prompt_id = Uuid::now_v7().to_string();
                        let created_at = braid_core::now_ms();
                        let Some(prompt) = prompt_from_dialog_event(
                            prompt_id.clone(),
                            &session_id,
                            Some(&session_url),
                            params,
                            created_at,
                        ) else {
                            continue;
                        };
                        {
                            let mut guard = state.lock().await;
                            guard.active_prompts.insert(
                                session_id,
                                ActivePrompt {
                                    prompt_id,
                                    cdp_session_id: cdp_session,
                                },
                            );
                        }
                        let _ = engine_events.send(EngineEvent::PagePrompt { prompt });
                    }
                    "Page.javascriptDialogClosed" => {
                        let Some(cdp_session) = event.session_id.clone() else {
                            continue;
                        };
                        let resolved = {
                            let mut guard = state.lock().await;
                            let session_id = guard
                                .active_prompts
                                .iter()
                                .find(|(_, active)| active.cdp_session_id == cdp_session)
                                .map(|(session_id, _)| session_id.clone());
                            session_id.and_then(|session_id| {
                                guard
                                    .active_prompts
                                    .remove(&session_id)
                                    .map(|active| (session_id, active.prompt_id))
                            })
                        };
                        if let Some((session_id, prompt_id)) = resolved {
                            let _ = engine_events.send(EngineEvent::PagePromptResolved {
                                session_id,
                                prompt_id,
                            });
                        }
                    }
                    "Runtime.consoleAPICalled" => {
                        let Some(params) = event.params.as_ref() else {
                            continue;
                        };
                        let Some(cdp_session) = event.session_id.clone() else {
                            continue;
                        };
                        let session_id = {
                            let guard = state.lock().await;
                            guard
                                .sessions
                                .values()
                                .find(|session| {
                                    session.space_id == space_id
                                        && session.cdp_session_id == cdp_session
                                        && session.is_live()
                                })
                                .map(|session| session.session_id.clone())
                        };
                        let Some(session_id) = session_id else {
                            continue;
                        };
                        let level = console_level_from_runtime(
                            params.get("type").and_then(Value::as_str).unwrap_or("log"),
                        );
                        let text = format_console_arguments(params.get("args"));
                        let frame = params
                            .get("stackTrace")
                            .and_then(|trace| trace.get("callFrames"))
                            .and_then(Value::as_array)
                            .and_then(|frames| frames.first());
                        let url = frame
                            .and_then(|frame| frame.get("url"))
                            .and_then(Value::as_str)
                            .filter(|url| !url.is_empty())
                            .map(str::to_owned);
                        let line = frame
                            .and_then(|frame| frame.get("lineNumber"))
                            .and_then(Value::as_u64)
                            .and_then(|line| u32::try_from(line).ok());
                        let column = frame
                            .and_then(|frame| frame.get("columnNumber"))
                            .and_then(Value::as_u64)
                            .and_then(|column| u32::try_from(column).ok());
                        let entry = BrowserConsoleEntry {
                            entry_id: Uuid::now_v7().to_string(),
                            session_id,
                            level,
                            text,
                            url,
                            line,
                            column,
                            timestamp: console_timestamp_ms(params.get("timestamp")),
                        };
                        let _ = engine_events.send(EngineEvent::ConsoleEntry(entry));
                    }
                    "Log.entryAdded" => {
                        let Some(params) = event.params.as_ref() else {
                            continue;
                        };
                        let Some(entry) = params.get("entry") else {
                            continue;
                        };
                        let Some(cdp_session) = event.session_id.clone() else {
                            continue;
                        };
                        let session_id = {
                            let guard = state.lock().await;
                            guard
                                .sessions
                                .values()
                                .find(|session| {
                                    session.space_id == space_id
                                        && session.cdp_session_id == cdp_session
                                        && session.is_live()
                                })
                                .map(|session| session.session_id.clone())
                        };
                        let Some(session_id) = session_id else {
                            continue;
                        };
                        let level = console_level_from_log(
                            entry.get("level").and_then(Value::as_str).unwrap_or("info"),
                        );
                        let text = entry
                            .get("text")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned();
                        let url = entry
                            .get("url")
                            .and_then(Value::as_str)
                            .filter(|url| !url.is_empty())
                            .map(str::to_owned);
                        let line = entry
                            .get("lineNumber")
                            .and_then(Value::as_u64)
                            .and_then(|line| u32::try_from(line).ok());
                        let column = entry
                            .get("columnNumber")
                            .and_then(Value::as_u64)
                            .and_then(|column| u32::try_from(column).ok());
                        let console_entry = BrowserConsoleEntry {
                            entry_id: Uuid::now_v7().to_string(),
                            session_id,
                            level,
                            text,
                            url,
                            line,
                            column,
                            timestamp: console_timestamp_ms(entry.get("timestamp")),
                        };
                        let _ = engine_events.send(EngineEvent::ConsoleEntry(console_entry));
                    }
                    "Browser.downloadWillBegin" | "Page.downloadWillBegin" => {
                        let Some(params) = event.params.as_ref() else {
                            continue;
                        };
                        let Some(guid) = params.get("guid").and_then(Value::as_str) else {
                            continue;
                        };
                        let filename = params
                            .get("suggestedFilename")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned();
                        let url = params
                            .get("url")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned();
                        let frame_id = params.get("frameId").and_then(Value::as_str);
                        let cdp_session = event.session_id.clone();
                        let (our_session_id, download_dir) = {
                            let guard = state.lock().await;
                            let session_id = guard
                                .sessions
                                .values()
                                .find(|session| {
                                    session.space_id == space_id
                                        && cdp_session.as_deref()
                                            == Some(session.cdp_session_id.as_str())
                                })
                                .or_else(|| {
                                    frame_id.and_then(|fid| {
                                        guard.sessions.values().find(|session| {
                                            session.space_id == space_id
                                                && session.main_frame_id.as_deref() == Some(fid)
                                                && session.is_live()
                                        })
                                    })
                                })
                                .or_else(|| {
                                    guard
                                        .sessions
                                        .values()
                                        .filter(|session| {
                                            session.space_id == space_id && session.is_live()
                                        })
                                        .max_by_key(|session| session.updated_at)
                                })
                                .map(|session| session.session_id.clone());
                            (session_id, guard.download_dirs.get(&space_id).cloned())
                        };
                        if PolicyEngine::new().is_executable_download(&filename, "") {
                            if !denied_downloads.insert(guid.to_owned()) {
                                continue;
                            }
                            let cancel_client = Arc::clone(&client);
                            let cancel_guid = guid.to_owned();
                            tokio::spawn(async move {
                                let _ = cancel_client
                                    .send_command(
                                        "Browser.cancelDownload",
                                        json!({ "guid": cancel_guid }),
                                        None,
                                    )
                                    .await;
                            });
                            let Some(session_id) = our_session_id else {
                                continue;
                            };
                            let now = braid_core::now_ms();
                            let _ = engine_events.send(EngineEvent::DownloadDenied {
                                download: Box::new(BrowserDownload {
                                    download_id: guid.to_owned(),
                                    session_id,
                                    url,
                                    redirect_origin: None,
                                    filename,
                                    mime: String::new(),
                                    size_bytes: 0,
                                    total_bytes: None,
                                    received_bytes: None,
                                    guid: Some(guid.to_owned()),
                                    sandbox_path: String::new(),
                                    status: BrowserDownloadStatus::Denied,
                                    approval_id: None,
                                    created_at: now,
                                    updated_at: now,
                                }),
                            });
                            continue;
                        }
                        if denied_downloads.contains(guid) || active_downloads.contains_key(guid) {
                            continue;
                        }
                        let Some(session_id) = our_session_id else {
                            continue;
                        };
                        let safe_name = BrowserSandbox::sanitize_filename(&filename);
                        let sandbox_path = download_dir
                            .map(|dir| dir.join(&safe_name).to_string_lossy().into_owned())
                            .unwrap_or_default();
                        active_downloads.insert(
                            guid.to_owned(),
                            TrackedDownload {
                                download_id: guid.to_owned(),
                                session_id: session_id.clone(),
                                guid: guid.to_owned(),
                                sandbox_path: sandbox_path.clone(),
                                received_bytes: 0,
                                total_bytes: None,
                            },
                        );
                        let _ = engine_events.send(EngineEvent::DownloadEvent(
                            DownloadEvent::DownloadStarted {
                                download_id: guid.to_owned(),
                                session_id,
                                guid: guid.to_owned(),
                                url,
                                filename,
                                mime: String::new(),
                                sandbox_path,
                                total_bytes: None,
                            },
                        ));
                    }
                    "Browser.downloadProgress" | "Page.downloadProgress" => {
                        let Some(params) = event.params.as_ref() else {
                            continue;
                        };
                        let Some(guid) = params.get("guid").and_then(Value::as_str) else {
                            continue;
                        };
                        let progress_state = params
                            .get("state")
                            .and_then(Value::as_str)
                            .unwrap_or("inProgress");
                        if denied_downloads.contains(guid) {
                            if matches!(progress_state, "completed" | "canceled") {
                                denied_downloads.remove(guid);
                            }
                            continue;
                        }
                        let received = cdp_byte_count(params.get("receivedBytes"));
                        let total =
                            cdp_byte_count(params.get("totalBytes")).filter(|bytes| *bytes > 0);
                        let file_path = params
                            .get("filePath")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|path| !path.is_empty())
                            .map(str::to_owned);
                        match progress_state {
                            "completed" => {
                                let Some(tracked) = active_downloads.remove(guid) else {
                                    continue;
                                };
                                let total_bytes = total.or(tracked.total_bytes);
                                let byte_size = received
                                    .filter(|bytes| *bytes > 0)
                                    .or(total_bytes)
                                    .unwrap_or(tracked.received_bytes);
                                let sandbox_path = file_path.or_else(|| {
                                    (!tracked.sandbox_path.is_empty())
                                        .then_some(tracked.sandbox_path)
                                });
                                let _ = engine_events.send(EngineEvent::DownloadEvent(
                                    DownloadEvent::DownloadCompleted {
                                        download_id: tracked.download_id,
                                        session_id: tracked.session_id,
                                        guid: tracked.guid,
                                        sandbox_path,
                                        byte_size,
                                        total_bytes,
                                    },
                                ));
                            }
                            "canceled" => {
                                let Some(tracked) = active_downloads.remove(guid) else {
                                    continue;
                                };
                                let _ = engine_events.send(EngineEvent::DownloadEvent(
                                    DownloadEvent::DownloadCanceled {
                                        download_id: tracked.download_id,
                                        session_id: tracked.session_id,
                                        guid: tracked.guid,
                                    },
                                ));
                            }
                            _ => {
                                let Some(tracked) = active_downloads.get_mut(guid) else {
                                    continue;
                                };
                                if let Some(bytes) = received {
                                    tracked.received_bytes = bytes;
                                }
                                if let Some(bytes) = total {
                                    tracked.total_bytes = Some(bytes);
                                }
                                let _ = engine_events.send(EngineEvent::DownloadEvent(
                                    DownloadEvent::DownloadProgress {
                                        download_id: tracked.download_id.clone(),
                                        session_id: tracked.session_id.clone(),
                                        guid: tracked.guid.clone(),
                                        received_bytes: tracked.received_bytes,
                                        total_bytes: tracked.total_bytes,
                                    },
                                ));
                            }
                        }
                    }
                    _ => {}
                }
            }
        })
    }

    async fn stop_space_impl(&self, space_id: &str, restart: bool) -> BrowserResult<()> {
        let space = {
            let mut state = self.state.lock().await;
            state.spaces.remove(space_id)
        };
        let Some(space) = space else {
            return Ok(());
        };
        if restart {
            space.restarting.store(true, Ordering::Release);
        } else {
            space.intentional_stop.store(true, Ordering::Release);
        }
        #[cfg(unix)]
        {
            unsafe {
                kill(-(space.pgid as i32), SIGTERM);
            }
            let mut rx = space.exited_tx.subscribe();
            let _ = tokio::time::timeout(TERMINATE_GRACE, rx.wait_for(|done| *done)).await;
            if !*space.exited_tx.borrow() {
                unsafe {
                    kill(-(space.pgid as i32), SIGKILL);
                }
                let mut kill_rx = space.exited_tx.subscribe();
                let _ =
                    tokio::time::timeout(Duration::from_secs(1), kill_rx.wait_for(|done| *done))
                        .await;
                if !*space.exited_tx.borrow() {
                    let mut child = space.child.lock().await;
                    let _ = child.start_kill();
                    let _ = child.wait().await;
                }
            }
        }
        #[cfg(not(unix))]
        {
            {
                let mut child = space.child.lock().await;
                let _ = child.start_kill();
            }
            let mut rx = space.exited_tx.subscribe();
            let _ = tokio::time::timeout(TERMINATE_GRACE, rx.wait_for(|done| *done)).await;
        }
        space.event_task.abort();
        let _ = space.client.close().await;
        let _ = tokio::fs::remove_file(&space.pid_file).await;
        Ok(())
    }

    async fn restart_space_as_headful(&self, space_id: &str) -> BrowserResult<()> {
        let (space, saved_sessions) = {
            let state = self.state.lock().await;
            let space = state.spaces.get(space_id).cloned().ok_or_else(|| {
                BrowserError::NotFound(format!("running browser space `{space_id}`"))
            })?;
            if space.display_mode == BrowserDisplayMode::Headful {
                return Ok(());
            }
            let sessions: Vec<(String, String, Option<String>, u32, bool)> = state
                .sessions
                .values()
                .filter(|session| session.space_id == space_id && session.is_live())
                .map(|session| {
                    (
                        session.session_id.clone(),
                        session.url.clone(),
                        session.thread_id.clone(),
                        session.zoom_percent,
                        session.muted,
                    )
                })
                .collect();
            (space, sessions)
        };
        let profile_dir = space.profile_dir.clone();
        let executable = space.executable.clone();
        let extra_args = space.extra_args.clone();
        self.stop_space_impl(space_id, true).await?;
        let runtime = self
            .start_process(
                space_id.to_owned(),
                profile_dir,
                BrowserDisplayMode::Headful,
                executable,
                extra_args,
            )
            .await?;
        let client = Arc::clone(&runtime.client);
        for (session_id, url, _, zoom_percent, muted) in saved_sessions {
            let target_url = if url.is_empty() {
                "about:blank".to_owned()
            } else {
                url.clone()
            };
            let target_id = client.create_target(&target_url).await?;
            let cdp_session_id = attach_target(&client, &target_id).await?;
            enable_session_domains(&client, &cdp_session_id).await;
            let zoom_script_id = if zoom_percent != 100 {
                apply_zoom_to_document(&client, &cdp_session_id, zoom_percent).await?;
                replace_zoom_persist_script(&client, &cdp_session_id, None, zoom_percent).await?
            } else {
                None
            };
            let mute_script_id = if muted {
                let _ = apply_mute_to_document(&client, &cdp_session_id, true).await;
                replace_mute_persist_script(&client, &cdp_session_id, None, true)
                    .await
                    .ok()
                    .flatten()
            } else {
                None
            };
            let mut state = self.state.lock().await;
            if let Some(session) = state.sessions.get_mut(&session_id) {
                session.target_id = target_id;
                session.cdp_session_id = cdp_session_id;
                session.main_frame_id = None;
                session.url = target_url;
                session.status = BrowserSessionStatus::Active;
                session.zoom_script_id = zoom_script_id;
                session.mute_script_id = mute_script_id;
                session.updated_at = braid_core::now_ms();
            }
        }
        Ok(())
    }

    async fn browser_set_download_behavior(
        &self,
        client: &EngineClient,
        directory: &Path,
    ) -> BrowserResult<()> {
        client
            .send_command(
                "Browser.setDownloadBehavior",
                json!({
                    "behavior": "allow",
                    "downloadPath": directory.display().to_string(),
                    "eventsEnabled": true,
                }),
                None,
            )
            .await?;
        Ok(())
    }
}

impl ChromiumEngine {
    async fn capture_snapshot_dom_fallback(
        &self,
        space: &SpaceRuntime,
        session: &SessionRuntime,
        request: &BrowserSnapshotRequest,
    ) -> BrowserResult<(BrowserSnapshot, HashMap<String, StoredRef>)> {
        let max_nodes = request.max_nodes.unwrap_or(200).clamp(1, 1_000);
        let script = format!(
            r#"(() => {{
                const selector = 'a[href],button,input,select,textarea,[role="button"],[role="link"],[contenteditable="true"],summary';
                const elements = Array.from(document.querySelectorAll(selector));
                const nodes = [];
                let index = 0;
                for (const element of elements) {{
                    if (index >= {max_nodes}) break;
                    const rect = element.getBoundingClientRect();
                    if (rect.width <= 0 || rect.height <= 0) continue;
                    index += 1;
                    nodes.push({{
                        ref: 'e' + index,
                        role: (element.getAttribute('role') || element.tagName || '').toLowerCase(),
                        name: (element.getAttribute('aria-label') || element.innerText || element.value || element.placeholder || '').trim().slice(0, 160),
                        value: typeof element.value === 'string' ? element.value.slice(0, 200) : null,
                        url: typeof element.href === 'string' ? element.href : null,
                        x: rect.left + rect.width / 2,
                        y: rect.top + rect.height / 2,
                        clip_x: Math.max(0, rect.left + (window.scrollX || 0)),
                        clip_y: Math.max(0, rect.top + (window.scrollY || 0)),
                        width: rect.width,
                        height: rect.height,
                        disabled: !!element.disabled,
                    }});
                }}
                const text = document.body ? (document.body.innerText || '') : '';
                return JSON.stringify({{
                    url: location.href,
                    title: document.title,
                    text: text.slice(0, 8192),
                    text_truncated: text.length > 8192,
                    nodes,
                }});
            }})()"#
        );
        let result = space
            .client
            .send_command(
                "Runtime.evaluate",
                json!({
                    "expression": script,
                    "returnByValue": true,
                    "awaitPromise": false,
                }),
                Some(&session.cdp_session_id),
            )
            .await?;
        let raw = result
            .get("result")
            .and_then(|value| value.get("value"))
            .and_then(Value::as_str)
            .ok_or_else(|| {
                BrowserError::Cdp("snapshot script returned no serialized payload".to_owned())
            })?;
        let payload: Value = serde_json::from_str(raw)?;
        let mut nodes = Vec::new();
        let mut refs = HashMap::new();
        for item in payload
            .get("nodes")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let node_ref = item
                .get("ref")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let x = item.get("x").and_then(Value::as_f64).unwrap_or(0.0);
            let y = item.get("y").and_then(Value::as_f64).unwrap_or(0.0);
            let width = item.get("width").and_then(Value::as_f64).unwrap_or(0.0);
            let height = item.get("height").and_then(Value::as_f64).unwrap_or(0.0);
            let clip_x = item
                .get("clip_x")
                .and_then(Value::as_f64)
                .unwrap_or_else(|| (x - width / 2.0).max(0.0));
            let clip_y = item
                .get("clip_y")
                .and_then(Value::as_f64)
                .unwrap_or_else(|| (y - height / 2.0).max(0.0));
            refs.insert(
                node_ref.clone(),
                StoredRef {
                    x,
                    y,
                    clip_x,
                    clip_y,
                    width,
                    height,
                },
            );
            nodes.push(BrowserSnapshotNode {
                node_ref,
                frame_id: session.cdp_session_id.clone(),
                backend_node_id: None,
                role: item
                    .get("role")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                name: item
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                value: item.get("value").and_then(Value::as_str).map(str::to_owned),
                url: item.get("url").and_then(Value::as_str).map(str::to_owned),
                x,
                y,
                width,
                height,
                visible: true,
                interactive: true,
                disabled: item
                    .get("disabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            });
        }
        let snapshot_id = Uuid::now_v7().to_string();
        let now = braid_core::now_ms();
        let url = payload
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or(&session.url)
            .to_owned();
        let title = payload
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or(&session.title)
            .to_owned();
        let text_excerpt = payload
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let text_truncated = payload
            .get("text_truncated")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        Ok((
            BrowserSnapshot {
                snapshot_id,
                session_id: session.session_id.clone(),
                generation: 0,
                url,
                title,
                format: BrowserSnapshotFormat::Combined,
                node_count: u32::try_from(nodes.len()).unwrap_or(u32::MAX),
                nodes,
                text_excerpt,
                text_truncated,
                screenshot_blob_sha256: None,
                captured_at: now,
                diff: None,
            },
            refs,
        ))
    }
}

#[async_trait]
impl BrowserEngine for ChromiumEngine {
    fn name(&self) -> &'static str {
        "chromium"
    }

    fn capabilities(&self) -> BrowserCapabilities {
        let native_window = !(cfg!(target_os = "linux")
            && std::env::var_os("DISPLAY").is_none()
            && std::env::var_os("WAYLAND_DISPLAY").is_none());
        BrowserCapabilities {
            supports_browser: true,
            browser_engine: self.config.engine_name.clone(),
            supports_native_browser_window: native_window,
            supports_browser_screencast: true,
            supports_browser_downloads: true,
            supports_browser_devtools: true,
            supports_cft_download: true,
        }
    }

    async fn launch_space(
        &self,
        space: &BrowserSpace,
        config: &BrowserLaunchConfig,
    ) -> BrowserResult<BrowserSpaceRuntime> {
        {
            let mut state = self.state.lock().await;
            state
                .space_policies
                .insert(space.space_id.clone(), space.policy.clone());
            if let Some(existing) = state.spaces.get(&space.space_id)
                && existing.alive.load(Ordering::Acquire)
                && existing.display_mode == config.display_mode
            {
                return Ok(BrowserSpaceRuntime {
                    space_id: space.space_id.clone(),
                    engine: self.config.engine_name.clone(),
                    process_id: Some(existing.pid),
                    display_mode: existing.display_mode,
                    browser_version: existing.browser_version.clone(),
                    native_window_available: existing.display_mode == BrowserDisplayMode::Headful,
                });
            }
        }
        let _ = self.stop_space_impl(&space.space_id, false).await;
        let executable = match config
            .executable_path
            .clone()
            .or_else(|| self.config.executable_path.clone())
        {
            Some(path) => path,
            None => BrowserDiscovery::default()
                .discover()
                .await?
                .map(|installation| installation.executable_path)
                .ok_or(BrowserError::BrowserNotInstalled)?,
        };
        let mut extra_args = self.config.extra_args.clone();
        extra_args.extend(config.extra_args.iter().cloned());
        let runtime = self
            .start_process(
                space.space_id.clone(),
                config.profile_dir.clone(),
                config.display_mode,
                executable,
                extra_args,
            )
            .await?;
        Ok(BrowserSpaceRuntime {
            space_id: space.space_id.clone(),
            engine: self.config.engine_name.clone(),
            process_id: Some(runtime.pid),
            display_mode: runtime.display_mode,
            browser_version: runtime.browser_version.clone(),
            native_window_available: runtime.display_mode == BrowserDisplayMode::Headful,
        })
    }

    async fn stop_space(&self, space_id: &str) -> BrowserResult<()> {
        self.stop_space_impl(space_id, false).await
    }

    async fn create_session(
        &self,
        space_id: &str,
        request: &OpenBrowserSessionRequest,
    ) -> BrowserResult<BrowserSession> {
        let space = {
            let state = self.state.lock().await;
            state.spaces.get(space_id).cloned().ok_or_else(|| {
                BrowserError::NotFound(format!("running browser space `{space_id}`"))
            })?
        };
        if !space.alive.load(Ordering::Acquire) {
            return Err(BrowserError::SessionClosed);
        }
        let url = request
            .url
            .clone()
            .filter(|url| !url.is_empty())
            .unwrap_or_else(|| "about:blank".to_owned());
        let target_id = space.client.create_target(&url).await?;
        let cdp_session_id = match attach_target(&space.client, &target_id).await {
            Ok(session_id) => session_id,
            Err(error) => {
                let _ = space
                    .client
                    .send_command("Target.closeTarget", json!({ "targetId": target_id }), None)
                    .await;
                return Err(error);
            }
        };
        enable_session_domains(&space.client, &cdp_session_id).await;
        let session_id = Uuid::now_v7().to_string();
        let now = braid_core::now_ms();
        let session = SessionRuntime {
            session_id: session_id.clone(),
            space_id: space_id.to_owned(),
            thread_id: request.thread_id.clone(),
            target_id,
            cdp_session_id,
            main_frame_id: None,
            url,
            title: String::new(),
            favicon_url: None,
            muted: false,
            loading: false,
            discarded: false,
            status: BrowserSessionStatus::Active,
            generation: 0,
            snapshot: None,
            last_error: None,
            zoom_percent: 100,
            zoom_script_id: None,
            mute_script_id: None,
            created_at: now,
            updated_at: now,
        };
        let browser_session = session.to_browser_session();
        {
            let mut state = self.state.lock().await;
            state.sessions.insert(session_id, session);
        }
        Ok(browser_session)
    }

    async fn set_space_policy(&self, space_id: &str, policy: &BrowserPolicy) -> BrowserResult<()> {
        let mut state = self.state.lock().await;
        state
            .space_policies
            .insert(space_id.to_owned(), policy.clone());
        Ok(())
    }

    async fn close_session(&self, session_id: &str) -> BrowserResult<()> {
        let (space, target_id, was_live) = {
            let state = self.state.lock().await;
            let session = state
                .sessions
                .get(session_id)
                .ok_or_else(|| BrowserError::NotFound(format!("browser session `{session_id}`")))?;
            let space = state.spaces.get(&session.space_id).cloned();
            (space, session.target_id.clone(), session.is_live())
        };
        if let Some(space) = &space
            && was_live
        {
            let _ = space
                .client
                .send_command("Target.closeTarget", json!({ "targetId": target_id }), None)
                .await;
        }
        let mut state = self.state.lock().await;
        if let Some(session) = state.sessions.get_mut(session_id) {
            session.status = BrowserSessionStatus::Closed;
            session.updated_at = braid_core::now_ms();
        }
        state.screencasts.remove(session_id);
        Ok(())
    }

    async fn navigate(
        &self,
        session_id: &str,
        request: &NavigateBrowserRequest,
        policy: &BrowserPolicy,
    ) -> BrowserResult<NavigationOutcome> {
        let evaluation = PolicyEngine::new().evaluate_url(
            policy,
            &request.url,
            BrowserActionPermission::ExecuteUrl,
        );
        if evaluation.decision == PolicyDecision::Deny {
            return Err(BrowserError::PolicyDenied(
                evaluation
                    .reason
                    .clone()
                    .unwrap_or_else(|| "navigation denied by space policy".to_owned()),
            ));
        }
        let (space, session) = self.active_session(session_id).await?;
        {
            let mut state = self.state.lock().await;
            state.blocked_navigations.remove(session_id);
        }
        let mut events = space.client.subscribe_events();
        let result = space
            .client
            .send_command(
                "Page.navigate",
                json!({ "url": request.url }),
                Some(&session.cdp_session_id),
            )
            .await?;
        if let Some(error_text) = result
            .get("errorText")
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
        {
            let now = braid_core::now_ms();
            let nav_error = classify_navigation_error(&request.url, error_text, now);
            let updated_session = {
                let mut state = self.state.lock().await;
                let Some(runtime) = state.sessions.get_mut(session_id) else {
                    return Err(BrowserError::SessionClosed);
                };
                if !runtime.is_live() {
                    return Err(BrowserError::SessionClosed);
                }
                runtime.url = request.url.clone();
                runtime.loading = false;
                runtime.last_error = Some(nav_error.clone());
                runtime.updated_at = now;
                runtime.to_browser_session()
            };
            return Ok(NavigationOutcome {
                session: updated_session.clone(),
                final_url: request.url.clone(),
                title: updated_session.title,
                navigation_occurred: false,
                policy_decision: evaluation.decision,
                policy_rule_id: evaluation.rule_id,
                navigation_error: Some(nav_error),
            });
        }
        let cdp_session_id = session.cdp_session_id.clone();
        let _ = CdpClient::<EngineTransport>::wait_for_event_on(
            &mut events,
            "Page.loadEventFired",
            LOAD_EVENT_TIMEOUT,
            |event| event.session_id.as_deref() == Some(cdp_session_id.as_str()),
        )
        .await;
        let blocked_url = {
            let mut state = self.state.lock().await;
            state.blocked_navigations.remove(session_id)
        };
        if blocked_url.is_some() {
            let now = braid_core::now_ms();
            let nav_error =
                classify_navigation_error(&request.url, "net::ERR_BLOCKED_BY_CLIENT", now);
            let updated_session = {
                let mut state = self.state.lock().await;
                let Some(runtime) = state.sessions.get_mut(session_id) else {
                    return Err(BrowserError::SessionClosed);
                };
                if !runtime.is_live() {
                    return Err(BrowserError::SessionClosed);
                }
                runtime.url = request.url.clone();
                runtime.loading = false;
                runtime.status = BrowserSessionStatus::Active;
                runtime.last_error = Some(nav_error.clone());
                runtime.updated_at = now;
                runtime.to_browser_session()
            };
            let _ = self.events.send(EngineEvent::SessionUpdated {
                session_id: session_id.to_owned(),
                space_id: session.space_id.clone(),
                url: request.url.clone(),
                title: updated_session.title.clone(),
                favicon_url: updated_session.favicon_url.clone(),
                loading: Some(false),
            });
            return Ok(NavigationOutcome {
                session: updated_session.clone(),
                final_url: request.url.clone(),
                title: updated_session.title,
                navigation_occurred: false,
                policy_decision: evaluation.decision,
                policy_rule_id: evaluation.rule_id,
                navigation_error: Some(nav_error),
            });
        }
        let (final_url, title, favicon_url) =
            refresh_session_metadata(&space.client, &cdp_session_id)
                .await
                .unwrap_or_else(|| (request.url.clone(), session.title.clone(), None));
        let final_url_blocked = final_url.starts_with("chrome-error://")
            || PolicyEngine::new()
                .evaluate_url(policy, &final_url, BrowserActionPermission::ExecuteUrl)
                .decision
                == PolicyDecision::Deny;
        if final_url_blocked {
            let now = braid_core::now_ms();
            let nav_error =
                classify_navigation_error(&request.url, "net::ERR_BLOCKED_BY_CLIENT", now);
            let updated_session = {
                let mut state = self.state.lock().await;
                let Some(runtime) = state.sessions.get_mut(session_id) else {
                    return Err(BrowserError::SessionClosed);
                };
                if !runtime.is_live() {
                    return Err(BrowserError::SessionClosed);
                }
                runtime.url = request.url.clone();
                runtime.loading = false;
                runtime.status = BrowserSessionStatus::Active;
                runtime.last_error = Some(nav_error.clone());
                runtime.updated_at = now;
                runtime.to_browser_session()
            };
            let _ = self.events.send(EngineEvent::SessionUpdated {
                session_id: session_id.to_owned(),
                space_id: session.space_id.clone(),
                url: request.url.clone(),
                title: updated_session.title.clone(),
                favicon_url: updated_session.favicon_url.clone(),
                loading: Some(false),
            });
            return Ok(NavigationOutcome {
                session: updated_session.clone(),
                final_url: request.url.clone(),
                title: updated_session.title,
                navigation_occurred: false,
                policy_decision: evaluation.decision,
                policy_rule_id: evaluation.rule_id,
                navigation_error: Some(nav_error),
            });
        }
        let updated_session = {
            let mut state = self.state.lock().await;
            let Some(runtime) = state.sessions.get_mut(session_id) else {
                return Err(BrowserError::SessionClosed);
            };
            if !runtime.is_live() {
                return Err(BrowserError::SessionClosed);
            }
            runtime.url = final_url.clone();
            if !title.is_empty() {
                runtime.title = title.clone();
            }
            runtime.favicon_url = favicon_url.clone();
            runtime.loading = false;
            runtime.last_error = None;
            runtime.status = BrowserSessionStatus::Active;
            runtime.updated_at = braid_core::now_ms();
            runtime.to_browser_session()
        };
        let _ = self.events.send(EngineEvent::SessionUpdated {
            session_id: session_id.to_owned(),
            space_id: session.space_id.clone(),
            url: final_url.clone(),
            title: updated_session.title.clone(),
            favicon_url: updated_session.favicon_url.clone(),
            loading: Some(false),
        });
        Ok(NavigationOutcome {
            session: updated_session,
            final_url,
            title,
            navigation_occurred: true,
            policy_decision: evaluation.decision,
            policy_rule_id: evaluation.rule_id,
            navigation_error: None,
        })
    }

    async fn capture_snapshot(
        &self,
        session_id: &str,
        request: &BrowserSnapshotRequest,
    ) -> BrowserResult<BrowserSnapshot> {
        let (space, session) = self.active_session(session_id).await?;
        let snapshot_request = SnapshotRequest {
            include_diff: request.include_diff,
            include_screenshot: false,
            max_nodes: request.max_nodes,
        };
        let mut rich_engine = SnapshotEngine::new(SnapshotConfig::default());
        let session_browser = session.to_browser_session();
        let rich = match rich_engine
            .capture_from_source(self, &session_browser, None, &snapshot_request)
            .await
        {
            Ok(snapshot) if !snapshot.nodes.is_empty() => Some(snapshot),
            _ => None,
        };
        let (mut snapshot, refs) = match rich {
            Some(mut snapshot) => {
                let refs = refs_from_snapshot_nodes(&snapshot.nodes);
                snapshot.generation = 0;
                (snapshot, refs)
            }
            None => {
                self.capture_snapshot_dom_fallback(&space, &session, request)
                    .await?
            }
        };
        let now = braid_core::now_ms();
        let chrome_error_snapshot = snapshot.url.starts_with("chrome-error://");
        let generation = {
            let mut state = self.state.lock().await;
            let runtime = state
                .sessions
                .get_mut(session_id)
                .ok_or(BrowserError::SessionClosed)?;
            runtime.generation = runtime.generation.saturating_add(1);
            runtime.snapshot = Some(StoredSnapshot {
                snapshot_id: snapshot.snapshot_id.clone(),
                refs: refs.clone(),
            });
            if chrome_error_snapshot {
                if !runtime.url.is_empty() && !runtime.url.starts_with("chrome-error://") {
                    snapshot.url = runtime.url.clone();
                }
                if !runtime.title.is_empty() {
                    snapshot.title = runtime.title.clone();
                }
            } else {
                if !snapshot.url.is_empty() {
                    runtime.url = snapshot.url.clone();
                }
                if !snapshot.title.is_empty() {
                    runtime.title = snapshot.title.clone();
                }
            }
            runtime.discarded = false;
            runtime.updated_at = now;
            runtime.generation
        };
        snapshot.generation = generation;
        snapshot.captured_at = if snapshot.captured_at > 0 {
            snapshot.captured_at
        } else {
            now
        };
        if snapshot.session_id.is_empty() {
            snapshot.session_id = session_id.to_owned();
        }
        Ok(snapshot)
    }

    async fn act(
        &self,
        session_id: &str,
        request: &BrowserActRequest,
    ) -> BrowserResult<BrowserActResponse> {
        let started_at = braid_core::now_ms();
        let (space, session) = self.active_session(session_id).await?;
        if !request.snapshot_id.is_empty() {
            let matches = session
                .snapshot
                .as_ref()
                .is_some_and(|snapshot| snapshot.snapshot_id == request.snapshot_id);
            if !matches {
                return Err(BrowserError::StaleSnapshot);
            }
        }
        let resolve_point = || -> BrowserResult<(f64, f64)> {
            if let (Some(x), Some(y)) = (request.x, request.y) {
                return Ok((x, y));
            }
            session
                .snapshot
                .as_ref()
                .and_then(|snapshot| snapshot.refs.get(&request.node_ref))
                .map(|stored| (stored.x, stored.y))
                .ok_or(BrowserError::StaleSnapshot)
        };
        let mut action_facts = vec!["executed via CDP".to_owned()];
        let cdp_session = Some(session.cdp_session_id.as_str());
        match request.kind {
            BrowserActionKind::Back => {
                let history = space
                    .client
                    .send_command("Page.getNavigationHistory", json!({}), cdp_session)
                    .await?;
                let index = history
                    .get("currentIndex")
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
                let entries = history
                    .get("entries")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                if index > 0 {
                    let entry_id = entries
                        .get((index - 1) as usize)
                        .and_then(|entry| entry.get("id"))
                        .and_then(Value::as_i64)
                        .ok_or_else(|| BrowserError::Cdp("no previous history entry".to_owned()))?;
                    space
                        .client
                        .send_command(
                            "Page.navigateToHistoryEntry",
                            json!({ "entryId": entry_id }),
                            cdp_session,
                        )
                        .await?;
                }
            }
            BrowserActionKind::Forward => {
                let history = space
                    .client
                    .send_command("Page.getNavigationHistory", json!({}), cdp_session)
                    .await?;
                let index = history
                    .get("currentIndex")
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
                let entries = history
                    .get("entries")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let next = (index + 1) as usize;
                if let Some(entry_id) = entries
                    .get(next)
                    .and_then(|entry| entry.get("id"))
                    .and_then(Value::as_i64)
                {
                    space
                        .client
                        .send_command(
                            "Page.navigateToHistoryEntry",
                            json!({ "entryId": entry_id }),
                            cdp_session,
                        )
                        .await?;
                }
            }
            BrowserActionKind::Reload => {
                space
                    .client
                    .send_command("Page.reload", json!({ "ignoreCache": false }), cdp_session)
                    .await?;
            }
            BrowserActionKind::Navigate => {
                let url = request.url.clone().ok_or_else(|| {
                    BrowserError::InvalidRequest("navigate action requires a url".to_owned())
                })?;
                space
                    .client
                    .send_command("Page.navigate", json!({ "url": url }), cdp_session)
                    .await?;
            }
            BrowserActionKind::Click
            | BrowserActionKind::DblClick
            | BrowserActionKind::Hover
            | BrowserActionKind::Type
            | BrowserActionKind::Press => {
                let (x, y) = if matches!(
                    request.kind,
                    BrowserActionKind::Type | BrowserActionKind::Press
                ) && request.x.is_none()
                    && request.node_ref.is_empty()
                {
                    (1.0, 1.0)
                } else {
                    resolve_point()?
                };
                match request.kind {
                    BrowserActionKind::Hover => {
                        space
                            .client
                            .send_command(
                                "Input.dispatchMouseEvent",
                                json!({ "type": "mouseMoved", "x": x, "y": y }),
                                cdp_session,
                            )
                            .await?;
                    }
                    BrowserActionKind::Click | BrowserActionKind::DblClick => {
                        let count = if request.kind == BrowserActionKind::DblClick {
                            2
                        } else {
                            1
                        };
                        let (button, buttons) = cdp_mouse_button(request.button.as_deref());
                        space
                            .client
                            .send_command(
                                "Input.dispatchMouseEvent",
                                json!({ "type": "mouseMoved", "x": x, "y": y }),
                                cdp_session,
                            )
                            .await?;
                        for click_count in 1..=count {
                            space
                                .client
                                .send_command(
                                    "Input.dispatchMouseEvent",
                                    json!({
                                        "type": "mousePressed",
                                        "x": x,
                                        "y": y,
                                        "button": button,
                                        "buttons": buttons,
                                        "clickCount": click_count,
                                    }),
                                    cdp_session,
                                )
                                .await?;
                            space
                                .client
                                .send_command(
                                    "Input.dispatchMouseEvent",
                                    json!({
                                        "type": "mouseReleased",
                                        "x": x,
                                        "y": y,
                                        "button": button,
                                        "buttons": 0,
                                        "clickCount": click_count,
                                    }),
                                    cdp_session,
                                )
                                .await?;
                        }
                    }
                    BrowserActionKind::Type => {
                        let text = request.text.clone().unwrap_or_default();
                        space
                            .client
                            .send_command("Input.insertText", json!({ "text": text }), cdp_session)
                            .await?;
                    }
                    BrowserActionKind::Press => {
                        let key = request.key.clone().ok_or_else(|| {
                            BrowserError::InvalidRequest("press action requires a key".to_owned())
                        })?;
                        let modifiers = cdp_key_modifiers(&request.modifiers);
                        let text = if modifiers & (1 | 2 | 4) == 0 && key.chars().count() == 1 {
                            key.clone()
                        } else {
                            String::new()
                        };
                        space
                            .client
                            .send_command(
                                "Input.dispatchKeyEvent",
                                json!({
                                    "type": "keyDown",
                                    "key": key,
                                    "modifiers": modifiers,
                                    "text": text,
                                }),
                                cdp_session,
                            )
                            .await?;
                        space
                            .client
                            .send_command(
                                "Input.dispatchKeyEvent",
                                json!({
                                    "type": "keyUp",
                                    "key": key,
                                    "modifiers": modifiers,
                                }),
                                cdp_session,
                            )
                            .await?;
                    }
                    _ => unreachable!(),
                }
            }
            BrowserActionKind::Scroll => {
                let (x, y) = resolve_point().unwrap_or((400.0, 300.0));
                space
                    .client
                    .send_command(
                        "Input.dispatchMouseEvent",
                        json!({
                            "type": "mouseWheel",
                            "x": x,
                            "y": y,
                            "deltaX": request.delta_x.unwrap_or(0.0),
                            "deltaY": request.delta_y.unwrap_or(0.0),
                        }),
                        cdp_session,
                    )
                    .await?;
            }
            BrowserActionKind::Drag => {
                let (x, y) = resolve_point()?;
                let end_x = x + request.delta_x.unwrap_or(0.0);
                let end_y = y + request.delta_y.unwrap_or(0.0);
                space
                    .client
                    .send_command(
                        "Input.dispatchMouseEvent",
                        json!({ "type": "mouseMoved", "x": x, "y": y }),
                        cdp_session,
                    )
                    .await?;
                space
                    .client
                    .send_command(
                        "Input.dispatchMouseEvent",
                        json!({
                            "type": "mousePressed",
                            "x": x,
                            "y": y,
                            "button": "left",
                            "clickCount": 1,
                        }),
                        cdp_session,
                    )
                    .await?;
                space
                    .client
                    .send_command(
                        "Input.dispatchMouseEvent",
                        json!({
                            "type": "mouseMoved",
                            "x": end_x,
                            "y": end_y,
                            "button": "left",
                            "buttons": 1,
                        }),
                        cdp_session,
                    )
                    .await?;
                space
                    .client
                    .send_command(
                        "Input.dispatchMouseEvent",
                        json!({
                            "type": "mouseReleased",
                            "x": end_x,
                            "y": end_y,
                            "button": "left",
                            "clickCount": 1,
                        }),
                        cdp_session,
                    )
                    .await?;
            }
            BrowserActionKind::Wait => {
                let wait_ms = request.wait_ms.unwrap_or(0).min(30_000);
                if wait_ms > 0 {
                    tokio::time::sleep(Duration::from_millis(wait_ms)).await;
                }
            }
            BrowserActionKind::Upload => {
                let paths: Vec<String> = request
                    .text
                    .as_deref()
                    .ok_or_else(|| {
                        BrowserError::InvalidRequest(
                            "upload action requires staged file paths".to_owned(),
                        )
                    })
                    .and_then(|text| {
                        serde_json::from_str::<Vec<String>>(text).map_err(|error| {
                            BrowserError::InvalidRequest(format!(
                                "upload action paths are invalid: {error}"
                            ))
                        })
                    })?;
                if paths.is_empty() {
                    return Err(BrowserError::InvalidRequest(
                        "upload action requires at least one staged file".to_owned(),
                    ));
                }
                for path in &paths {
                    if !Path::new(path).is_file() {
                        return Err(BrowserError::InvalidRequest(format!(
                            "staged upload file does not exist: {path}"
                        )));
                    }
                }
                let mut events = space.client.subscribe_events();
                space
                    .client
                    .send_command(
                        "Page.setInterceptFileChooserDialog",
                        json!({ "enabled": true }),
                        cdp_session,
                    )
                    .await?;
                let upload_result: BrowserResult<()> = async {
                    let mut attached = false;
                    let can_click = !request.node_ref.is_empty()
                        || (request.x.is_some() && request.y.is_some());
                    if can_click && let Ok((x, y)) = resolve_point() {
                        space
                            .client
                            .send_command(
                                "Input.dispatchMouseEvent",
                                json!({ "type": "mousePressed", "x": x, "y": y, "button": "left", "clickCount": 1 }),
                                cdp_session,
                            )
                            .await?;
                        space
                            .client
                            .send_command(
                                "Input.dispatchMouseEvent",
                                json!({ "type": "mouseReleased", "x": x, "y": y, "button": "left", "clickCount": 1 }),
                                cdp_session,
                            )
                            .await?;
                        let cdp_session_id = session.cdp_session_id.clone();
                        if let Ok(event) = CdpClient::<EngineTransport>::wait_for_event_on(
                            &mut events,
                            "Page.fileChooserOpened",
                            Duration::from_secs(2),
                            |event| event.session_id.as_deref() == Some(cdp_session_id.as_str()),
                        )
                        .await
                            && let Some(backend_node_id) = event
                                .params
                                .as_ref()
                                .and_then(|params| params.get("backendNodeId"))
                                .and_then(Value::as_i64)
                        {
                            space
                                .client
                                .send_command(
                                    "DOM.setFileInputFiles",
                                    json!({ "files": paths, "backendNodeId": backend_node_id }),
                                    cdp_session,
                                )
                                .await?;
                            attached = true;
                        }
                    }
                    if !attached {
                        let document = space
                            .client
                            .send_command("DOM.getDocument", json!({ "depth": 0 }), cdp_session)
                            .await?;
                        let root_node_id = document
                            .get("root")
                            .and_then(|root| root.get("nodeId"))
                            .and_then(Value::as_i64)
                            .ok_or_else(|| {
                                BrowserError::Cdp(
                                    "DOM.getDocument returned no root nodeId".to_owned(),
                                )
                            })?;
                        let query = space
                            .client
                            .send_command(
                                "DOM.querySelector",
                                json!({
                                    "nodeId": root_node_id,
                                    "selector": "input[type=file]",
                                }),
                                cdp_session,
                            )
                            .await?;
                        let node_id = query.get("nodeId").and_then(Value::as_i64).unwrap_or(0);
                        if node_id <= 0 {
                            return Err(BrowserError::NotFound(
                                "no file input found on the current page".to_owned(),
                            ));
                        }
                        space
                            .client
                            .send_command(
                                "DOM.setFileInputFiles",
                                json!({ "files": paths, "nodeId": node_id }),
                                cdp_session,
                            )
                            .await?;
                    }
                    Ok(())
                }
                .await;
                let _ = space
                    .client
                    .send_command(
                        "Page.setInterceptFileChooserDialog",
                        json!({ "enabled": false }),
                        cdp_session,
                    )
                    .await;
                upload_result?;
            }
            BrowserActionKind::Select => {
                let (x, y) = resolve_point()?;
                let script = select_element_script(x, y, &request.select_values);
                let eval = space
                    .client
                    .send_command(
                        "Runtime.evaluate",
                        json!({
                            "expression": script,
                            "returnByValue": true,
                            "awaitPromise": false,
                        }),
                        cdp_session,
                    )
                    .await?;
                let raw = eval
                    .pointer("/result/value")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        BrowserError::Cdp("select script returned no serialized result".to_owned())
                    })?;
                let selected = parse_select_result(raw)?;
                action_facts.push(format!("selected: {}", selected.join(", ")));
            }
            BrowserActionKind::ScriptEvaluate => {
                let expression = request
                    .text
                    .as_deref()
                    .filter(|text| !text.trim().is_empty())
                    .ok_or_else(|| {
                        BrowserError::InvalidRequest(
                            "script_evaluate action requires a script expression in `text`"
                                .to_owned(),
                        )
                    })?;
                let eval = space
                    .client
                    .send_command(
                        "Runtime.evaluate",
                        json!({
                            "expression": expression,
                            "returnByValue": true,
                            "awaitPromise": true,
                        }),
                        cdp_session,
                    )
                    .await?;
                let summary = format_script_evaluate_result(&eval)?;
                action_facts.push(format!("script_result: {summary}"));
            }
            other => {
                return Err(BrowserError::Unsupported(format!(
                    "action kind {other:?} is not supported by the Chromium act primitive"
                )));
            }
        }
        let finished_at = braid_core::now_ms();
        let input_digest = hex::encode(Sha256::digest(serde_json::to_vec(request)?));
        let origin = url::Url::parse(&session.url)
            .ok()
            .and_then(|url| {
                url.host_str()
                    .map(|host| format!("{}://{}", url.scheme(), host))
            })
            .unwrap_or_default();
        let action = BrowserAction {
            action_id: Uuid::now_v7().to_string(),
            session_id: session_id.to_owned(),
            turn_id: None,
            actor: "chromium".to_owned(),
            tool: "browser_act".to_owned(),
            origin: origin.clone(),
            action_kind: request.kind,
            input_digest,
            result_status: BrowserActionResult::Ok,
            host_facts: BrowserHostFacts {
                facts: action_facts,
                final_url: Some(session.url.clone()),
                origin: (!origin.is_empty()).then_some(origin),
                navigation_hops: Vec::new(),
                blocked_redirect_count: 0,
                uploads_cleared: false,
                masked: false,
                download_path: None,
                screenshot_blob_sha256: None,
            },
            approval_id: None,
            trace_id: Uuid::now_v7().to_string(),
            started_at,
            finished_at: Some(finished_at),
        };
        Ok(BrowserActResponse {
            action,
            snapshot: None,
            effects: None,
        })
    }

    async fn respond_prompt(
        &self,
        session_id: &str,
        prompt_id: &str,
        request: &BrowserPromptRespondRequest,
    ) -> BrowserResult<()> {
        let (space, session) = self.active_session(session_id).await?;
        let active = {
            let state = self.state.lock().await;
            state.active_prompts.get(session_id).cloned()
        };
        if let Some(active) = &active
            && active.prompt_id != prompt_id
        {
            return Err(BrowserError::NotFound(format!(
                "page prompt `{prompt_id}` is not pending for session `{session_id}`"
            )));
        }
        let mut params = json!({ "accept": request.accept });
        if let Some(prompt_text) = &request.prompt_text {
            params["promptText"] = json!(prompt_text);
        }
        let cdp_session_id = active
            .map(|active| active.cdp_session_id)
            .unwrap_or_else(|| session.cdp_session_id.clone());
        space
            .client
            .send_command("Page.handleJavaScriptDialog", params, Some(&cdp_session_id))
            .await?;
        let mut state = self.state.lock().await;
        if state
            .active_prompts
            .get(session_id)
            .is_some_and(|active| active.prompt_id == prompt_id)
        {
            state.active_prompts.remove(session_id);
        }
        Ok(())
    }

    async fn discard_session(&self, session_id: &str) -> BrowserResult<()> {
        let (space, session) = self.active_session(session_id).await?;
        let _ = space
            .client
            .send_command(
                "Page.navigate",
                json!({ "url": "about:blank" }),
                Some(&session.cdp_session_id),
            )
            .await;
        let mut state = self.state.lock().await;
        if let Some(runtime) = state.sessions.get_mut(session_id) {
            runtime.discarded = true;
            runtime.snapshot = None;
            runtime.loading = false;
            runtime.updated_at = braid_core::now_ms();
        }
        state.active_prompts.remove(session_id);
        Ok(())
    }

    async fn restore_session(&self, session_id: &str, url: &str) -> BrowserResult<()> {
        let (space, session) = self.active_session(session_id).await?;
        let target = if url.trim().is_empty() {
            "about:blank"
        } else {
            url
        };
        let _ = space
            .client
            .send_command(
                "Page.navigate",
                json!({ "url": target }),
                Some(&session.cdp_session_id),
            )
            .await;
        let mut state = self.state.lock().await;
        if let Some(runtime) = state.sessions.get_mut(session_id) {
            runtime.discarded = false;
            runtime.url = target.to_owned();
            runtime.loading = false;
            runtime.updated_at = braid_core::now_ms();
        }
        Ok(())
    }

    async fn resolve_ref_point(&self, session_id: &str, node_ref: &str) -> Option<(f64, f64)> {
        if node_ref.is_empty() {
            return None;
        }
        let state = self.state.lock().await;
        state
            .sessions
            .get(session_id)
            .and_then(|session| session.snapshot.as_ref())
            .and_then(|snapshot| snapshot.refs.get(node_ref))
            .map(|stored| (stored.x, stored.y))
    }

    async fn grab_hover(
        &self,
        session_id: &str,
        request: &BrowserGrabHoverRequest,
    ) -> BrowserResult<BrowserGrabHoverResponse> {
        if !request.x.is_finite() || !request.y.is_finite() {
            return Err(BrowserError::InvalidRequest(
                "grab hover coordinates must be finite numbers".to_owned(),
            ));
        }
        let (space, session) = self.active_session(session_id).await?;
        let raw = evaluate_grab_script(
            &space.client,
            &session.cdp_session_id,
            build_grab_hover_script(request.x, request.y),
            "grab hover",
        )
        .await?;
        parse_grab_hover_result(&raw)
    }

    async fn grab_element(
        &self,
        session_id: &str,
        request: &BrowserGrabRequest,
    ) -> BrowserResult<(BrowserGrabPayload, Option<Vec<u8>>)> {
        if !request.x.is_finite() || !request.y.is_finite() {
            return Err(BrowserError::InvalidRequest(
                "grab element coordinates must be finite numbers".to_owned(),
            ));
        }
        let (space, session) = self.active_session(session_id).await?;
        let raw = evaluate_grab_script(
            &space.client,
            &session.cdp_session_id,
            build_grab_element_script(request.x, request.y),
            "grab element",
        )
        .await?;
        let (payload, clip) = parse_grab_element_result(&raw, &session.url, &session.title)?;
        let png = if request.include_screenshot {
            match clip {
                Some(clip) => {
                    capture_element_clip(&space.client, &session.cdp_session_id, clip).await?
                }
                None => None,
            }
        } else {
            None
        };
        Ok((payload, png))
    }

    async fn screenshot(
        &self,
        session_id: &str,
        request: &BrowserScreenshotRequest,
    ) -> BrowserResult<BrowserScreenshotResponse> {
        self.screenshot_bytes(session_id, request)
            .await
            .map(|(response, _)| response)
    }

    async fn screenshot_bytes(
        &self,
        session_id: &str,
        request: &BrowserScreenshotRequest,
    ) -> BrowserResult<(BrowserScreenshotResponse, Option<Vec<u8>>)> {
        let (space, session) = self.active_session(session_id).await?;
        if PolicyEngine::new().is_sensitive_host(&session.url) {
            let (width, height) = viewport_dimensions(&space.client, &session.cdp_session_id).await;
            let (response, bytes) = masked_screenshot_capture(
                width.unwrap_or(1280),
                height.unwrap_or(800),
                request.full_page,
            );
            return Ok((response, Some(bytes)));
        }
        let clip = match request
            .node_ref
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            Some(node_ref) => {
                let stored = session
                    .snapshot
                    .as_ref()
                    .and_then(|snapshot| snapshot.refs.get(node_ref))
                    .copied()
                    .ok_or(BrowserError::StaleSnapshot)?;
                Some(ScreenshotClip {
                    x: stored.clip_x.max(0.0),
                    y: stored.clip_y.max(0.0),
                    width: stored.width.max(1.0),
                    height: stored.height.max(1.0),
                })
            }
            None => None,
        };
        let params = build_screenshot_params(request.full_page, clip);
        let result = space
            .client
            .send_command(
                "Page.captureScreenshot",
                params,
                Some(&session.cdp_session_id),
            )
            .await?;
        let encoded = result.get("data").and_then(Value::as_str).ok_or_else(|| {
            BrowserError::Cdp("Page.captureScreenshot returned no data".to_owned())
        })?;
        let bytes = base64_decode(encoded).map_err(BrowserError::Cdp)?;
        let blob_sha256 = hex::encode(Sha256::digest(&bytes));
        let (width, height) = if let Some(clip) = clip {
            (
                clip.width.round().max(1.0) as u32,
                clip.height.round().max(1.0) as u32,
            )
        } else {
            let mut width = 0u32;
            let mut height = 0u32;
            if let Ok(metrics) = space
                .client
                .send_command(
                    "Page.getLayoutMetrics",
                    json!({}),
                    Some(&session.cdp_session_id),
                )
                .await
            {
                let viewport = metrics
                    .get("cssVisualViewport")
                    .or_else(|| metrics.get("cssLayoutViewport"));
                if let Some(viewport) = viewport {
                    width = viewport
                        .get("clientWidth")
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0)
                        .round() as u32;
                    height = viewport
                        .get("clientHeight")
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0)
                        .round() as u32;
                }
            }
            (width, height)
        };
        Ok((
            BrowserScreenshotResponse {
                blob_sha256,
                mime: "image/png".to_owned(),
                width,
                height,
                action: None,
            },
            Some(bytes),
        ))
    }

    async fn set_viewport(
        &self,
        session_id: &str,
        width: u32,
        height: u32,
        dpr_x100: Option<u32>,
        mobile: bool,
    ) -> BrowserResult<()> {
        let (space, session) = self.active_session(session_id).await?;
        let width = width.clamp(160, 4096);
        let height = height.clamp(160, 4096);
        let device_scale_factor = f64::from(dpr_x100.unwrap_or(100).max(1)) / 100.0;
        space
            .client
            .send_command(
                "Emulation.setDeviceMetricsOverride",
                json!({
                    "width": width,
                    "height": height,
                    "deviceScaleFactor": device_scale_factor,
                    "mobile": mobile,
                }),
                Some(&session.cdp_session_id),
            )
            .await?;
        Ok(())
    }

    async fn clear_viewport_override(&self, session_id: &str) -> BrowserResult<()> {
        let (space, session) = self.active_session(session_id).await?;
        space
            .client
            .send_command(
                "Emulation.clearDeviceMetricsOverride",
                json!({}),
                Some(&session.cdp_session_id),
            )
            .await?;
        space
            .client
            .send_command(
                "Emulation.setTouchEmulationEnabled",
                json!({ "enabled": false }),
                Some(&session.cdp_session_id),
            )
            .await?;
        Ok(())
    }

    async fn set_touch_emulation(&self, session_id: &str, enabled: bool) -> BrowserResult<()> {
        let (space, session) = self.active_session(session_id).await?;
        space
            .client
            .send_command(
                "Emulation.setTouchEmulationEnabled",
                json!({ "enabled": enabled }),
                Some(&session.cdp_session_id),
            )
            .await?;
        Ok(())
    }

    async fn set_color_scheme(
        &self,
        session_id: &str,
        mode: BrowserAppearanceMode,
    ) -> BrowserResult<()> {
        let (space, session) = self.active_session(session_id).await?;
        let features = match mode {
            BrowserAppearanceMode::Light => {
                json!([{ "name": "prefers-color-scheme", "value": "light" }])
            }
            BrowserAppearanceMode::Dark => {
                json!([{ "name": "prefers-color-scheme", "value": "dark" }])
            }
            BrowserAppearanceMode::System | BrowserAppearanceMode::Unknown => json!([]),
        };
        space
            .client
            .send_command(
                "Emulation.setEmulatedMedia",
                json!({ "features": features }),
                Some(&session.cdp_session_id),
            )
            .await?;
        Ok(())
    }

    async fn set_user_agent(&self, session_id: &str, user_agent: &str) -> BrowserResult<()> {
        let (space, session) = self.active_session(session_id).await?;
        space
            .client
            .send_command(
                "Emulation.setUserAgentOverride",
                json!({ "userAgent": user_agent }),
                Some(&session.cdp_session_id),
            )
            .await?;
        Ok(())
    }

    async fn import_cookies(
        &self,
        session_id: &str,
        cookies: &[BrowserCookieInput],
    ) -> BrowserResult<()> {
        if cookies.is_empty() {
            return Ok(());
        }
        let (space, session) = self.active_session(session_id).await?;
        let payload: Vec<Value> = cookies
            .iter()
            .map(crate::cookies::cookie_to_cdp_params)
            .collect();
        space
            .client
            .send_command(
                "Network.setCookies",
                json!({ "cookies": payload }),
                Some(&session.cdp_session_id),
            )
            .await?;
        Ok(())
    }

    async fn clear_cookies(&self, session_id: &str, domain: Option<&str>) -> BrowserResult<()> {
        let (space, session) = self.active_session(session_id).await?;
        let Some(domain) = domain.map(str::trim).filter(|value| !value.is_empty()) else {
            space
                .client
                .send_command(
                    "Network.clearBrowserCookies",
                    json!({}),
                    Some(&session.cdp_session_id),
                )
                .await?;
            return Ok(());
        };
        let result = space
            .client
            .send_command(
                "Network.getCookies",
                json!({}),
                Some(&session.cdp_session_id),
            )
            .await?;
        let cookies = result
            .get("cookies")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for cookie in cookies {
            let Some(cookie_domain) = cookie.get("domain").and_then(Value::as_str) else {
                continue;
            };
            if !crate::cookies::cookie_domain_matches(cookie_domain, domain) {
                continue;
            }
            let Some(name) = cookie.get("name").and_then(Value::as_str) else {
                continue;
            };
            let path = cookie.get("path").and_then(Value::as_str).unwrap_or("/");
            space
                .client
                .send_command(
                    "Network.deleteCookies",
                    json!({
                        "name": name,
                        "domain": cookie_domain,
                        "path": path,
                    }),
                    Some(&session.cdp_session_id),
                )
                .await?;
        }
        Ok(())
    }

    async fn cancel_download(&self, session_id: &str, guid: &str) -> BrowserResult<()> {
        let (space, session) = self.active_session(session_id).await?;
        let browser_context_id = space
            .client
            .send_command(
                "Target.getTargetInfo",
                json!({ "targetId": session.target_id }),
                None,
            )
            .await
            .ok()
            .and_then(|value| {
                value
                    .pointer("/targetInfo/browserContextId")
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())
                    .map(str::to_owned)
            });
        let params = match browser_context_id {
            Some(browser_context_id) => json!({
                "guid": guid,
                "browserContextId": browser_context_id,
            }),
            None => json!({ "guid": guid }),
        };
        space
            .client
            .send_command("Browser.cancelDownload", params, None)
            .await?;
        Ok(())
    }

    async fn stop_loading(&self, session_id: &str) -> BrowserResult<()> {
        let (space, session) = self.active_session(session_id).await?;
        space
            .client
            .send_command("Page.stopLoading", json!({}), Some(&session.cdp_session_id))
            .await?;
        let updated = {
            let mut state = self.state.lock().await;
            if let Some(runtime) = state.sessions.get_mut(session_id)
                && runtime.is_live()
            {
                runtime.loading = false;
                runtime.updated_at = braid_core::now_ms();
                Some((
                    runtime.url.clone(),
                    runtime.title.clone(),
                    runtime.favicon_url.clone(),
                ))
            } else {
                None
            }
        };
        if let Some((url, title, favicon_url)) = updated {
            let _ = self.events.send(EngineEvent::SessionUpdated {
                session_id: session_id.to_owned(),
                space_id: session.space_id,
                url,
                title,
                favicon_url,
                loading: Some(false),
            });
        }
        Ok(())
    }

    async fn reload_with_options(
        &self,
        session_id: &str,
        ignore_cache: bool,
    ) -> BrowserResult<BrowserNavigateResponse> {
        let (space, session) = self.active_session(session_id).await?;
        {
            let mut state = self.state.lock().await;
            state.blocked_navigations.remove(session_id);
        }
        let mut events = space.client.subscribe_events();
        space
            .client
            .send_command(
                "Page.reload",
                json!({ "ignoreCache": ignore_cache }),
                Some(&session.cdp_session_id),
            )
            .await?;
        let cdp_session_id = session.cdp_session_id.clone();
        let _ = CdpClient::<EngineTransport>::wait_for_event_on(
            &mut events,
            "Page.loadEventFired",
            LOAD_EVENT_TIMEOUT,
            |event| event.session_id.as_deref() == Some(cdp_session_id.as_str()),
        )
        .await;
        let blocked = {
            let mut state = self.state.lock().await;
            state.blocked_navigations.remove(session_id)
        };
        if blocked.is_some() {
            let now = braid_core::now_ms();
            let nav_error =
                classify_navigation_error(&session.url, "net::ERR_BLOCKED_BY_CLIENT", now);
            let updated_session = {
                let mut state = self.state.lock().await;
                let Some(runtime) = state.sessions.get_mut(session_id) else {
                    return Err(BrowserError::SessionClosed);
                };
                if !runtime.is_live() {
                    return Err(BrowserError::SessionClosed);
                }
                runtime.loading = false;
                runtime.last_error = Some(nav_error.clone());
                runtime.updated_at = now;
                runtime.to_browser_session()
            };
            return Ok(BrowserNavigateResponse {
                session: updated_session,
                snapshot: None,
                navigation_error: Some(nav_error),
            });
        }
        let (final_url, title, favicon_url) =
            refresh_session_metadata(&space.client, &cdp_session_id)
                .await
                .unwrap_or_else(|| {
                    (
                        session.url.clone(),
                        session.title.clone(),
                        session.favicon_url.clone(),
                    )
                });
        let space_policy = {
            let state = self.state.lock().await;
            state.space_policies.get(&session.space_id).cloned()
        };
        let final_url_blocked = final_url.starts_with("chrome-error://")
            || space_policy.is_some_and(|space_policy| {
                PolicyEngine::new()
                    .evaluate_url(
                        &space_policy,
                        &final_url,
                        BrowserActionPermission::ExecuteUrl,
                    )
                    .decision
                    == PolicyDecision::Deny
            });
        if final_url_blocked {
            let now = braid_core::now_ms();
            let nav_error =
                classify_navigation_error(&session.url, "net::ERR_BLOCKED_BY_CLIENT", now);
            let updated_session = {
                let mut state = self.state.lock().await;
                let Some(runtime) = state.sessions.get_mut(session_id) else {
                    return Err(BrowserError::SessionClosed);
                };
                if !runtime.is_live() {
                    return Err(BrowserError::SessionClosed);
                }
                runtime.loading = false;
                runtime.last_error = Some(nav_error.clone());
                runtime.updated_at = now;
                runtime.to_browser_session()
            };
            return Ok(BrowserNavigateResponse {
                session: updated_session,
                snapshot: None,
                navigation_error: Some(nav_error),
            });
        }
        let updated_session = {
            let mut state = self.state.lock().await;
            let Some(runtime) = state.sessions.get_mut(session_id) else {
                return Err(BrowserError::SessionClosed);
            };
            if !runtime.is_live() {
                return Err(BrowserError::SessionClosed);
            }
            if !final_url.is_empty() {
                runtime.url = final_url.clone();
            }
            if !title.is_empty() {
                runtime.title = title.clone();
            }
            if favicon_url.is_some() {
                runtime.favicon_url = favicon_url.clone();
            }
            runtime.loading = false;
            runtime.last_error = None;
            runtime.updated_at = braid_core::now_ms();
            runtime.to_browser_session()
        };
        let _ = self.events.send(EngineEvent::SessionUpdated {
            session_id: session_id.to_owned(),
            space_id: session.space_id,
            url: updated_session.url.clone(),
            title: updated_session.title.clone(),
            favicon_url: updated_session.favicon_url.clone(),
            loading: Some(false),
        });
        Ok(BrowserNavigateResponse {
            session: updated_session,
            snapshot: None,
            navigation_error: None,
        })
    }

    async fn set_muted(&self, session_id: &str, muted: bool) -> BrowserResult<()> {
        let (space, session) = self.active_session(session_id).await?;
        let _ = apply_mute_to_document(&space.client, &session.cdp_session_id, muted).await;
        let new_script_id = replace_mute_persist_script(
            &space.client,
            &session.cdp_session_id,
            session.mute_script_id.as_deref(),
            muted,
        )
        .await
        .ok()
        .flatten();
        let mut state = self.state.lock().await;
        let runtime = state
            .sessions
            .get_mut(session_id)
            .ok_or(BrowserError::SessionClosed)?;
        runtime.muted = muted;
        runtime.mute_script_id = new_script_id;
        runtime.updated_at = braid_core::now_ms();
        Ok(())
    }

    async fn set_ignore_certificate_errors(
        &self,
        session_id: &str,
        ignore: bool,
    ) -> BrowserResult<()> {
        let (space, session) = self.active_session(session_id).await?;
        space
            .client
            .send_command(
                "Security.setIgnoreCertificateErrors",
                json!({ "ignore": ignore }),
                Some(&session.cdp_session_id),
            )
            .await?;
        Ok(())
    }

    async fn set_download_behavior(&self, space_id: &str, directory: &Path) -> BrowserResult<()> {
        ensure_private_dir_sync(directory)?;
        let space = {
            let mut state = self.state.lock().await;
            state
                .download_dirs
                .insert(space_id.to_owned(), directory.to_path_buf());
            state.spaces.get(space_id).cloned().ok_or_else(|| {
                BrowserError::NotFound(format!("running browser space `{space_id}`"))
            })?
        };
        self.browser_set_download_behavior(&space.client, directory)
            .await
    }

    async fn start_screencast(
        &self,
        session_id: &str,
        config: &ScreencastConfig,
    ) -> BrowserResult<()> {
        let (space, session) = self.active_session(session_id).await?;
        let config = ScreencastConfig {
            max_width: config.max_width.max(1),
            max_height: config.max_height.max(1),
            dpr_x100: config.dpr_x100.max(1),
            max_fps: config.max_fps.clamp(1, 60),
            quality: config.quality.clamp(1, 100),
        };
        let was_active = {
            let mut state = self.state.lock().await;
            let was_active = state.screencasts.contains_key(session_id);
            state.screencasts.insert(
                session_id.to_owned(),
                ScreencastState {
                    config,
                    seq: 0,
                    capture_width: 0,
                    capture_height: 0,
                },
            );
            was_active
        };
        if was_active {
            let _ = space
                .client
                .send_command(
                    "Page.stopScreencast",
                    json!({}),
                    Some(&session.cdp_session_id),
                )
                .await;
        }
        // Chromium only emits Page.screencastFrame events for the foreground
        // target in a space, so switching back to a background session would
        // otherwise leave its canvas black until the page repaints.
        let _ = space
            .client
            .send_command(
                "Target.activateTarget",
                json!({ "targetId": session.target_id }),
                None,
            )
            .await;
        // The emulated viewport is owned by `set_viewport`/`resize` so starting a
        // screencast never clobbers a preset's viewport or mobile emulation.
        // Request every frame: Chrome's `everyNthFrame` drops isolated static
        // repaints, including the first frame after startScreencast, leaving a
        // freshly visible canvas black. The WebSocket watch channel and canvas
        // decoder already coalesce stale frames under backpressure.
        let every_nth_frame = 1;
        let result = space
            .client
            .send_command(
                "Page.startScreencast",
                json!({
                    "format": "jpeg",
                    "quality": config.quality,
                    "maxWidth": config.max_width,
                    "maxHeight": config.max_height,
                    "everyNthFrame": every_nth_frame,
                }),
                Some(&session.cdp_session_id),
            )
            .await;
        if let Err(error) = result {
            let mut state = self.state.lock().await;
            state.screencasts.remove(session_id);
            return Err(error);
        }
        Ok(())
    }

    async fn stop_screencast(&self, session_id: &str) -> BrowserResult<()> {
        let (space, session) = {
            let state = self.state.lock().await;
            let session =
                state.sessions.get(session_id).cloned().ok_or_else(|| {
                    BrowserError::NotFound(format!("browser session `{session_id}`"))
                })?;
            let space = state.spaces.get(&session.space_id).cloned();
            (space, session)
        };
        {
            let mut state = self.state.lock().await;
            state.screencasts.remove(session_id);
        }
        if let Some(space) = space
            && space.alive.load(Ordering::Acquire)
        {
            let _ = space
                .client
                .send_command(
                    "Page.stopScreencast",
                    json!({}),
                    Some(&session.cdp_session_id),
                )
                .await;
        }
        Ok(())
    }

    async fn open_native_window(&self, session_id: &str) -> BrowserResult<()> {
        self.open_native_window_with_bounds(session_id, None).await
    }

    fn subscribe_events(&self) -> Option<broadcast::Receiver<EngineEvent>> {
        Some(self.events.subscribe())
    }

    async fn open_native_window_with_bounds(
        &self,
        session_id: &str,
        bounds: Option<NativeWindowBounds>,
    ) -> BrowserResult<()> {
        let (space, mut session) = self.active_session(session_id).await?;
        if space.display_mode == BrowserDisplayMode::Headless {
            self.restart_space_as_headful(&session.space_id).await?;
            let refreshed = {
                let state = self.state.lock().await;
                state
                    .sessions
                    .get(session_id)
                    .cloned()
                    .ok_or(BrowserError::SessionClosed)?
            };
            session = refreshed;
            let space = {
                let state = self.state.lock().await;
                state
                    .spaces
                    .get(&session.space_id)
                    .cloned()
                    .ok_or(BrowserError::SessionClosed)?
            };
            return self.open_native_window_on(&space, &session, bounds).await;
        }
        self.open_native_window_on(&space, &session, bounds).await
    }

    async fn health(&self, space_id: &str) -> BrowserResult<bool> {
        let state = self.state.lock().await;
        Ok(state
            .spaces
            .get(space_id)
            .is_some_and(|space| space.alive.load(Ordering::Acquire)))
    }

    async fn find_in_page(
        &self,
        session_id: &str,
        text: &str,
        forward: bool,
        find_next: bool,
    ) -> BrowserResult<(u32, u32)> {
        let (space, session) = self.active_session(session_id).await?;
        let script = find_in_page_script(text, forward, find_next);
        let result = space
            .client
            .send_command(
                "Runtime.evaluate",
                json!({
                    "expression": script,
                    "returnByValue": true,
                    "awaitPromise": false,
                }),
                Some(&session.cdp_session_id),
            )
            .await?;
        let raw = result
            .pointer("/result/value")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                BrowserError::Cdp("find script returned no serialized result".to_owned())
            })?;
        parse_find_result(raw)
    }

    async fn set_zoom(&self, session_id: &str, percent: u32) -> BrowserResult<()> {
        let percent = percent.clamp(25, 300);
        let (space, session) = self.active_session(session_id).await?;
        apply_zoom_to_document(&space.client, &session.cdp_session_id, percent).await?;
        let new_script_id = replace_zoom_persist_script(
            &space.client,
            &session.cdp_session_id,
            session.zoom_script_id.as_deref(),
            percent,
        )
        .await?;
        let mut state = self.state.lock().await;
        let runtime = state
            .sessions
            .get_mut(session_id)
            .ok_or(BrowserError::SessionClosed)?;
        runtime.zoom_percent = percent;
        runtime.zoom_script_id = new_script_id;
        runtime.updated_at = braid_core::now_ms();
        Ok(())
    }

    async fn navigation_state(&self, session_id: &str) -> BrowserResult<(bool, bool, u32)> {
        let (space, session) = self.active_session(session_id).await?;
        let history = space
            .client
            .send_command(
                "Page.getNavigationHistory",
                json!({}),
                Some(&session.cdp_session_id),
            )
            .await;
        navigation_state_from_cdp(history, session.zoom_percent)
    }
}

/// Derive back/forward availability from a CDP navigation history response.
///
/// Chromium's error page (for example `ERR_CONNECTION_REFUSED`) leaves the target detached from
/// an active page, so `Page.getNavigationHistory` fails with `-32000 Not attached to an active
/// page`. Treat that state as empty history instead of surfacing an HTTP 500 to the workbench.
fn navigation_state_from_cdp(
    history: BrowserResult<Value>,
    zoom_percent: u32,
) -> BrowserResult<(bool, bool, u32)> {
    let history = match history {
        Ok(history) => history,
        Err(BrowserError::Cdp(message)) if message.contains("Not attached to an active page") => {
            return Ok((false, false, zoom_percent));
        }
        Err(error) => return Err(error),
    };
    let index = history
        .get("currentIndex")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let entry_count = history
        .get("entries")
        .and_then(Value::as_array)
        .map_or(0, |entries| entries.len() as i64);
    Ok((index > 0, index + 1 < entry_count, zoom_percent))
}

impl ChromiumEngine {
    async fn open_native_window_on(
        &self,
        space: &SpaceRuntime,
        session: &SessionRuntime,
        bounds: Option<NativeWindowBounds>,
    ) -> BrowserResult<()> {
        let _ = space
            .client
            .send_command(
                "Page.bringToFront",
                json!({}),
                Some(&session.cdp_session_id),
            )
            .await;
        let _ = space
            .client
            .send_command(
                "Target.activateTarget",
                json!({ "targetId": session.target_id }),
                None,
            )
            .await;
        let window = space
            .client
            .send_command(
                "Browser.getWindowForTarget",
                json!({ "targetId": session.target_id }),
                None,
            )
            .await?;
        let window_id = window
            .get("windowId")
            .and_then(Value::as_i64)
            .ok_or_else(|| {
                BrowserError::Cdp("Browser.getWindowForTarget returned no windowId".to_owned())
            })?;
        let current_state = window
            .get("bounds")
            .and_then(|value| value.get("windowState"))
            .and_then(Value::as_str);
        if current_state != Some("normal") {
            let _ = space
                .client
                .send_command(
                    "Browser.setWindowBounds",
                    json!({ "windowId": window_id, "bounds": { "windowState": "normal" } }),
                    None,
                )
                .await;
        }
        let target_bounds = bounds.map(|host| {
            let width = host.width.max(800) as i32;
            let height = host.height.max(600) as i32;
            json!({
                "left": host.x + host.width as i32,
                "top": host.y,
                "width": width,
                "height": height,
                "windowState": "normal",
            })
        });
        if let Some(target_bounds) = target_bounds {
            space
                .client
                .send_command(
                    "Browser.setWindowBounds",
                    json!({ "windowId": window_id, "bounds": target_bounds }),
                    None,
                )
                .await?;
        }
        Ok(())
    }
}

fn refs_from_snapshot_nodes(nodes: &[BrowserSnapshotNode]) -> HashMap<String, StoredRef> {
    let mut refs = HashMap::new();
    for node in nodes {
        let width = node.width.max(0.0);
        let height = node.height.max(0.0);
        refs.insert(
            node.node_ref.clone(),
            StoredRef {
                x: node.x + width / 2.0,
                y: node.y + height / 2.0,
                clip_x: node.x.max(0.0),
                clip_y: node.y.max(0.0),
                width,
                height,
            },
        );
    }
    refs
}

#[async_trait]
impl SnapshotCdpSource for ChromiumEngine {
    async fn get_full_ax_tree(&self, session_id: &str) -> BrowserResult<Value> {
        let (space, session) = self.active_session(session_id).await?;
        space
            .client
            .send_command(
                "Accessibility.getFullAXTree",
                json!({ "depth": -1 }),
                Some(&session.cdp_session_id),
            )
            .await
    }

    async fn capture_dom_snapshot(&self, session_id: &str) -> BrowserResult<Value> {
        let (space, session) = self.active_session(session_id).await?;
        capture_dom_snapshot_cdp(&space.client, &session.cdp_session_id).await
    }

    async fn collect_oopif_frames(
        &self,
        session_id: &str,
    ) -> BrowserResult<Vec<OopifFrameCapture>> {
        let (space, session) = self.active_session(session_id).await?;
        let targets = space
            .client
            .send_command("Target.getTargets", json!({}), None)
            .await
            .unwrap_or(Value::Null);
        let mut frames = Vec::new();
        for info in targets
            .get("targetInfos")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if frames.len() >= 8 {
                break;
            }
            let target_type = info.get("type").and_then(Value::as_str).unwrap_or_default();
            if target_type != "iframe" {
                continue;
            }
            let url = info.get("url").and_then(Value::as_str).unwrap_or_default();
            if !url.starts_with("http://") && !url.starts_with("https://") {
                continue;
            }
            let Some(target_id) = info.get("targetId").and_then(Value::as_str) else {
                continue;
            };
            let Ok(attach) = space
                .client
                .send_command(
                    "Target.attachToTarget",
                    json!({ "targetId": target_id, "flatten": true }),
                    None,
                )
                .await
            else {
                continue;
            };
            let Some(cdp_session_id) = attach.get("sessionId").and_then(Value::as_str) else {
                continue;
            };
            let ax_tree = space
                .client
                .send_command(
                    "Accessibility.getFullAXTree",
                    json!({ "depth": -1 }),
                    Some(cdp_session_id),
                )
                .await
                .unwrap_or(Value::Null);
            let dom_snapshot = capture_dom_snapshot_cdp(&space.client, cdp_session_id)
                .await
                .ok();
            let _ = space
                .client
                .send_command(
                    "Target.detachFromTarget",
                    json!({ "sessionId": cdp_session_id }),
                    None,
                )
                .await;
            let origin = url::Url::parse(url)
                .ok()
                .and_then(|parsed| {
                    let host = parsed.host_str()?;
                    Some(match parsed.port() {
                        Some(port) => format!("{}://{}:{}", parsed.scheme(), host, port),
                        None => format!("{}://{}", parsed.scheme(), host),
                    })
                })
                .unwrap_or_default();
            let _ = &session;
            frames.push(OopifFrameCapture {
                frame_id: target_id.to_owned(),
                origin,
                url: Some(url.to_owned()),
                ax_tree,
                dom_snapshot,
            });
        }
        Ok(frames)
    }
}

fn flatten_dom_nodes(node: &Value, nodes: &mut Vec<Value>, element_refs: &mut Vec<(usize, i64)>) {
    if node.is_null() {
        return;
    }
    let mut inserted_index = None;
    let backend = node
        .get("backendNodeId")
        .and_then(Value::as_i64)
        .or_else(|| node.get("backendDOMNodeId").and_then(Value::as_i64));
    if let Some(backend) = backend {
        let node_name = node
            .get("nodeName")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let node_value = node
            .get("nodeValue")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let attributes = node.get("attributes").cloned().unwrap_or_else(|| json!([]));
        let index = nodes.len();
        nodes.push(json!({
            "nodeName": node_name,
            "nodeValue": node_value,
            "backendNodeId": backend,
            "attributes": attributes,
        }));
        inserted_index = Some(index);
        let node_type = node.get("nodeType").and_then(Value::as_i64).unwrap_or(0);
        if node_type == 1 || node_type == 0 {
            element_refs.push((index, backend));
        }
    }
    let _ = inserted_index;
    for key in ["children", "shadowRoots"] {
        if let Some(children) = node.get(key).and_then(Value::as_array) {
            for child in children {
                flatten_dom_nodes(child, nodes, element_refs);
            }
        }
    }
    if let Some(document_node) = node.get("contentDocument").filter(|value| !value.is_null()) {
        flatten_dom_nodes(document_node, nodes, element_refs);
    }
    if let Some(template) = node.get("templateContent").filter(|value| !value.is_null()) {
        flatten_dom_nodes(template, nodes, element_refs);
    }
}

async fn capture_dom_snapshot_cdp(
    client: &EngineClient,
    cdp_session_id: &str,
) -> BrowserResult<Value> {
    let document = client
        .send_command(
            "DOM.getDocument",
            json!({ "depth": -1, "pierce": true }),
            Some(cdp_session_id),
        )
        .await?;
    let root = document.get("root").cloned().unwrap_or(Value::Null);
    let mut nodes = Vec::new();
    let mut element_refs = Vec::new();
    flatten_dom_nodes(&root, &mut nodes, &mut element_refs);
    let mut node_indices = Vec::new();
    let mut bounds = Vec::new();
    let mut texts = Vec::new();
    for (node_index, backend_node_id) in element_refs.into_iter().take(400) {
        let Ok(box_model) = client
            .send_command(
                "DOM.getBoxModel",
                json!({ "backendNodeId": backend_node_id }),
                Some(cdp_session_id),
            )
            .await
        else {
            continue;
        };
        let Some(quad) = box_model
            .get("model")
            .and_then(|model| model.get("content"))
            .and_then(Value::as_array)
        else {
            continue;
        };
        let coordinates: Vec<f64> = quad.iter().filter_map(Value::as_f64).collect();
        if coordinates.len() < 8 {
            continue;
        }
        let mut min_x = f64::INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        for pair in coordinates.chunks_exact(2) {
            min_x = min_x.min(pair[0]);
            min_y = min_y.min(pair[1]);
            max_x = max_x.max(pair[0]);
            max_y = max_y.max(pair[1]);
        }
        let width = (max_x - min_x).max(0.0);
        let height = (max_y - min_y).max(0.0);
        if width <= 0.0 || height <= 0.0 {
            continue;
        }
        node_indices.push(node_index);
        bounds.push(json!([min_x, min_y, width, height]));
        texts.push(json!(""));
    }
    let document_url = root
        .get("documentURL")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let title = client
        .send_command(
            "Runtime.evaluate",
            json!({ "expression": "document.title", "returnByValue": true }),
            Some(cdp_session_id),
        )
        .await
        .ok()
        .and_then(|value| {
            value
                .pointer("/result/value")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_default();
    Ok(json!({
        "strings": [],
        "documents": [{
            "documentURL": document_url,
            "title": title,
            "nodes": nodes,
            "layout": {
                "nodeIndex": node_indices,
                "bounds": bounds,
                "text": texts,
            },
        }],
    }))
}

/// Keep the unused import visible in the public contract for Wave 1 navigation results.
pub type ChromiumNavigateResponse = BrowserNavigateResponse;

async fn attach_target(client: &EngineClient, target_id: &str) -> BrowserResult<String> {
    let attach = client
        .send_command(
            "Target.attachToTarget",
            json!({ "targetId": target_id, "flatten": true }),
            None,
        )
        .await?;
    Ok(attach
        .get("sessionId")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| target_id.to_owned()))
}

async fn enable_session_domains(client: &EngineClient, cdp_session_id: &str) {
    for domain in [
        "Page.enable",
        "Runtime.enable",
        "Log.enable",
        "Network.enable",
        "DOM.enable",
        "Accessibility.enable",
    ] {
        let _ = client
            .send_command(domain, json!({}), Some(cdp_session_id))
            .await;
    }
    let _ = client
        .send_command(
            "Fetch.enable",
            json!({
                "patterns": [{
                    "urlPattern": "*",
                    "resourceType": "Document",
                    "requestStage": "Request"
                }]
            }),
            Some(cdp_session_id),
        )
        .await;
}

/// Injected page-find script template; placeholders are replaced before evaluation.
///
/// Current Chrome rejects `Page.findInPage` with `-32601`, so find runs in the page through the
/// CSS Custom Highlight API and keeps its ranges on `window.__braidFind`.
const FIND_IN_PAGE_JS: &str = r#"(() => {
  const query = __BRAID_FIND_QUERY__;
  const findNext = __BRAID_FIND_NEXT__;
  const direction = __BRAID_FIND_DIRECTION__;
  const clear = () => {
    try { delete window.__braidFind; } catch (_) { window.__braidFind = undefined; }
    if (window.CSS && CSS.highlights) {
      CSS.highlights.delete('braid-find');
      CSS.highlights.delete('braid-find-active');
    }
    const style = document.getElementById('__braid-find-style');
    if (style) style.remove();
  };
  if (typeof query !== 'string' || query.trim().length === 0) {
    clear();
    return '0:0';
  }
  const collect = () => {
    const ranges = [];
    const lower = query.toLowerCase();
    const skip = { SCRIPT: true, STYLE: true, NOSCRIPT: true, TEXTAREA: true };
    if (!document.body) return ranges;
    const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT, {
      acceptNode(node) {
        const parent = node.parentElement;
        if (!parent || skip[parent.tagName]) return NodeFilter.FILTER_REJECT;
        return node.data && node.data.length > 0 ? NodeFilter.FILTER_ACCEPT : NodeFilter.FILTER_REJECT;
      },
    });
    let node;
    while ((node = walker.nextNode())) {
      const haystack = node.data.toLowerCase();
      let from = 0;
      while (ranges.length < 1000) {
        const at = haystack.indexOf(lower, from);
        if (at < 0) break;
        const range = document.createRange();
        range.setStart(node, at);
        range.setEnd(node, at + query.length);
        ranges.push(range);
        from = at + Math.max(1, query.length);
      }
      if (ranges.length >= 1000) break;
    }
    return ranges;
  };
  let state = window.__braidFind;
  if (findNext && state && state.text === query && Array.isArray(state.ranges) && state.ranges.length > 0) {
    state.index = (state.index + direction + state.ranges.length) % state.ranges.length;
  } else {
    const ranges = collect();
    state = { text: query, ranges, index: 0 };
    window.__braidFind = state;
  }
  if (!state.ranges.length) {
    clear();
    return '0:0';
  }
  let style = document.getElementById('__braid-find-style');
  if (!style) {
    style = document.createElement('style');
    style.id = '__braid-find-style';
    style.textContent = '::highlight(braid-find) { background-color: #fde047; color: #111; } ::highlight(braid-find-active) { background-color: #f97316; color: #111; }';
    (document.head || document.documentElement).appendChild(style);
  }
  if (window.CSS && CSS.highlights && typeof Highlight === 'function') {
    CSS.highlights.set('braid-find', new Highlight(...state.ranges));
    CSS.highlights.set('braid-find-active', new Highlight(state.ranges[state.index]));
  }
  const active = state.ranges[state.index];
  const container = active.startContainer;
  const element = container.nodeType === Node.ELEMENT_NODE ? container : container.parentElement;
  if (element && typeof element.scrollIntoView === 'function') {
    element.scrollIntoView({ block: 'center', inline: 'nearest' });
  }
  return state.ranges.length + ':' + (state.index + 1);
})()"#;

/// Build the injected JS run by `Runtime.evaluate` for one find/next request.
fn find_in_page_script(text: &str, forward: bool, find_next: bool) -> String {
    let query = serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_owned());
    FIND_IN_PAGE_JS
        .replace(
            "__BRAID_FIND_NEXT__",
            if find_next { "true" } else { "false" },
        )
        .replace("__BRAID_FIND_DIRECTION__", if forward { "1" } else { "-1" })
        .replace("__BRAID_FIND_QUERY__", &query)
}

fn parse_find_result(raw: &str) -> BrowserResult<(u32, u32)> {
    let (matches, ordinal) = raw.split_once(':').ok_or_else(|| {
        BrowserError::Cdp(format!("find script returned malformed result `{raw}`"))
    })?;
    let matches = matches.parse::<u32>().map_err(|_| {
        BrowserError::Cdp(format!(
            "find script returned malformed match count `{raw}`"
        ))
    })?;
    let ordinal = ordinal.parse::<u32>().map_err(|_| {
        BrowserError::Cdp(format!(
            "find script returned malformed match ordinal `{raw}`"
        ))
    })?;
    Ok((matches, ordinal))
}

fn zoom_factor(percent: u32) -> String {
    format!("{}", f64::from(percent) / 100.0)
}

/// Build the JS that applies layout CSS zoom to the current document.
fn apply_zoom_script(percent: u32) -> String {
    if percent == 100 {
        "(() => { if (document.documentElement) document.documentElement.style.removeProperty('zoom'); })()"
            .to_owned()
    } else {
        let factor = zoom_factor(percent);
        format!(
            "(() => {{ if (document.documentElement) {{ document.documentElement.style.setProperty('zoom', '{factor}'); }} }})()"
        )
    }
}

/// Build the new-document script installed by `Page.addScriptToEvaluateOnNewDocument`.
fn zoom_persist_script(percent: u32) -> String {
    let factor = zoom_factor(percent);
    format!(
        "(() => {{ const apply = () => {{ if (document.documentElement) {{ document.documentElement.style.setProperty('zoom', '{factor}'); }} }}; apply(); if (document.readyState === 'loading') {{ document.addEventListener('DOMContentLoaded', apply, {{ once: true }}); }} }})();"
    )
}

async fn apply_zoom_to_document(
    client: &EngineClient,
    cdp_session_id: &str,
    percent: u32,
) -> BrowserResult<()> {
    client
        .send_command(
            "Runtime.evaluate",
            json!({
                "expression": apply_zoom_script(percent),
                "returnByValue": true,
                "awaitPromise": false,
            }),
            Some(cdp_session_id),
        )
        .await?;
    Ok(())
}

async fn replace_zoom_persist_script(
    client: &EngineClient,
    cdp_session_id: &str,
    previous_script_id: Option<&str>,
    percent: u32,
) -> BrowserResult<Option<String>> {
    if let Some(identifier) = previous_script_id {
        client
            .send_command(
                "Page.removeScriptToEvaluateOnNewDocument",
                json!({ "identifier": identifier }),
                Some(cdp_session_id),
            )
            .await?;
    }
    if percent == 100 {
        return Ok(None);
    }
    let result = client
        .send_command(
            "Page.addScriptToEvaluateOnNewDocument",
            json!({ "source": zoom_persist_script(percent) }),
            Some(cdp_session_id),
        )
        .await?;
    let identifier = result
        .get("identifier")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            BrowserError::Cdp(
                "Page.addScriptToEvaluateOnNewDocument returned no identifier".to_owned(),
            )
        })?;
    Ok(Some(identifier.to_owned()))
}

async fn viewport_dimensions(
    client: &EngineClient,
    cdp_session_id: &str,
) -> (Option<u32>, Option<u32>) {
    let Ok(metrics) = client
        .send_command("Page.getLayoutMetrics", json!({}), Some(cdp_session_id))
        .await
    else {
        return (None, None);
    };
    let viewport = metrics
        .get("cssVisualViewport")
        .or_else(|| metrics.get("cssLayoutViewport"));
    let Some(viewport) = viewport else {
        return (None, None);
    };
    let width = viewport
        .get("clientWidth")
        .and_then(Value::as_f64)
        .map(|value| value.round() as u32)
        .filter(|value| *value > 0);
    let height = viewport
        .get("clientHeight")
        .and_then(Value::as_f64)
        .map(|value| value.round() as u32)
        .filter(|value| *value > 0);
    (width, height)
}

/// Maximum byte length accepted for a session favicon URL.
const MAX_FAVICON_URL_BYTES: usize = 2048;

/// Validate and bound a page favicon URL discovered in DOM `<link rel*="icon">`.
///
/// Accepts only `http(s):` URLs or small safe `data:image/` payloads up to 2048 bytes.
fn sanitize_favicon_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_FAVICON_URL_BYTES
        || trimmed.chars().any(char::is_control)
    {
        return None;
    }
    let lowered = trimmed.to_ascii_lowercase();
    if lowered.starts_with("http://") || lowered.starts_with("https://") {
        let parsed = url::Url::parse(trimmed).ok()?;
        return matches!(parsed.scheme(), "http" | "https").then(|| trimmed.to_owned());
    }
    if let Some(rest) = lowered.strip_prefix("data:image/") {
        let (meta, _) = rest.split_once(',')?;
        let mime_subtype = meta.split(';').next()?.trim();
        let safe_raster = matches!(
            mime_subtype,
            "png"
                | "x-icon"
                | "vnd.microsoft.icon"
                | "jpeg"
                | "jpg"
                | "webp"
                | "gif"
                | "avif"
                | "bmp"
        );
        if safe_raster {
            return Some(trimmed.to_owned());
        }
        if mime_subtype == "svg+xml"
            && !lowered.contains("<script")
            && !lowered.contains("javascript:")
            && !lowered.contains("foreignobject")
            && !lowered.contains("onload=")
            && !lowered.contains("onerror=")
        {
            return Some(trimmed.to_owned());
        }
    }
    None
}

/// Build the JS that mutes or unmutes all `<audio>` and `<video>` elements in the document.
fn apply_mute_script(muted: bool) -> String {
    let flag = if muted { "true" } else { "false" };
    format!(
        "(() => {{ \
            const muted = {flag}; \
            window.__braidMuted = muted; \
            for (const el of document.querySelectorAll('audio, video')) {{ \
                try {{ el.muted = muted; }} catch (_) {{}} \
            }} \
        }})()"
    )
}

/// Build the new-document script that keeps `<audio>`/`<video>` elements muted across navigation.
fn mute_persist_script() -> String {
    "(() => { \
        window.__braidMuted = true; \
        const muteAll = (root) => { \
            if (!root || typeof root.querySelectorAll !== 'function') return; \
            for (const el of root.querySelectorAll('audio, video')) { \
                try { el.muted = true; } catch (_) {} \
            } \
        }; \
        const start = () => { \
            muteAll(document); \
            if (typeof MutationObserver === 'function' && document.documentElement) { \
                new MutationObserver(() => { if (window.__braidMuted) muteAll(document); }) \
                    .observe(document.documentElement, { childList: true, subtree: true }); \
            } \
        }; \
        if (document.readyState === 'loading') { \
            document.addEventListener('DOMContentLoaded', start, { once: true }); \
        } else { \
            start(); \
        } \
    })();"
        .to_owned()
}

async fn apply_mute_to_document(
    client: &EngineClient,
    cdp_session_id: &str,
    muted: bool,
) -> BrowserResult<()> {
    client
        .send_command(
            "Runtime.evaluate",
            json!({
                "expression": apply_mute_script(muted),
                "returnByValue": true,
                "awaitPromise": false,
            }),
            Some(cdp_session_id),
        )
        .await?;
    Ok(())
}

async fn replace_mute_persist_script(
    client: &EngineClient,
    cdp_session_id: &str,
    previous_script_id: Option<&str>,
    muted: bool,
) -> BrowserResult<Option<String>> {
    if let Some(identifier) = previous_script_id {
        let _ = client
            .send_command(
                "Page.removeScriptToEvaluateOnNewDocument",
                json!({ "identifier": identifier }),
                Some(cdp_session_id),
            )
            .await;
    }
    if !muted {
        return Ok(None);
    }
    let result = client
        .send_command(
            "Page.addScriptToEvaluateOnNewDocument",
            json!({ "source": mute_persist_script() }),
            Some(cdp_session_id),
        )
        .await?;
    Ok(result
        .get("identifier")
        .and_then(Value::as_str)
        .map(str::to_owned))
}

async fn refresh_session_metadata(
    client: &EngineClient,
    cdp_session_id: &str,
) -> Option<(String, String, Option<String>)> {
    let result = client
        .send_command(
            "Runtime.evaluate",
            json!({
                "expression": "(() => { const icon = document.querySelector('link[rel~=\"icon\"], link[rel*=\"icon\"]'); const href = icon && typeof icon.href === 'string' ? icon.href : ''; return JSON.stringify({ url: location.href, title: document.title, favicon_url: href || null }); })()",
                "returnByValue": true,
            }),
            Some(cdp_session_id),
        )
        .await
        .ok()?;
    let raw = result.get("result")?.get("value")?.as_str()?;
    let parsed: Value = serde_json::from_str(raw).ok()?;
    let url = parsed.get("url")?.as_str()?.to_owned();
    let title = parsed
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let favicon_url = parsed
        .get("favicon_url")
        .and_then(Value::as_str)
        .and_then(sanitize_favicon_url);
    Some((url, title, favicon_url))
}

fn restrict_file_permissions(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(metadata) = std::fs::metadata(path) {
            let mut permissions = metadata.permissions();
            permissions.set_mode(0o600);
            let _ = std::fs::set_permissions(path, permissions);
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

async fn spawn_browser(
    executable: &Path,
    args: &[String],
    profile_dir: &Path,
    loopback_cdp: bool,
) -> BrowserResult<(EngineTransport, tokio::process::Child)> {
    #[cfg(unix)]
    {
        if loopback_cdp {
            spawn_with_loopback_ws(executable, args, profile_dir).await
        } else {
            let _ = profile_dir;
            spawn_with_pipe(executable, args).await
        }
    }
    #[cfg(not(unix))]
    {
        let _ = loopback_cdp;
        spawn_with_loopback_ws(executable, args, profile_dir).await
    }
}

#[cfg(unix)]
const SIGTERM: i32 = 15;
#[cfg(unix)]
const SIGKILL: i32 = 9;

#[cfg(unix)]
unsafe extern "C" {
    fn setsid() -> i32;
    fn kill(pid: i32, sig: i32) -> i32;
}

#[cfg(unix)]
async fn spawn_with_pipe(
    executable: &Path,
    args: &[String],
) -> BrowserResult<(EngineTransport, tokio::process::Child)> {
    let (parent_writer, child_reader) = tokio::net::unix::pipe::pipe().map_err(BrowserError::Io)?;
    let (child_writer, parent_reader) = tokio::net::unix::pipe::pipe().map_err(BrowserError::Io)?;
    // Chrome expects blocking descriptors on fd 3 (read) and fd 4 (write). Tokio pipe ends are
    // created with `O_CLOEXEC | O_NONBLOCK`, so convert the child ends to blocking mode first;
    // the parent ends keep their non-blocking async semantics.
    let child_read_owned = child_reader.into_blocking_fd().map_err(BrowserError::Io)?;
    let child_write_owned = child_writer.into_blocking_fd().map_err(BrowserError::Io)?;
    let child_read_fd = {
        use std::os::fd::AsRawFd;
        child_read_owned.as_raw_fd()
    };
    let child_write_fd = {
        use std::os::fd::AsRawFd;
        child_write_owned.as_raw_fd()
    };
    let mut command = tokio::process::Command::new(executable);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    // Safety: the pre-exec closure only performs async-signal-safe descriptor and session calls.
    unsafe {
        command.pre_exec(move || {
            if setsid() < 0 {
                return Err(std::io::Error::last_os_error());
            }
            relocate_child_pipe_fds(child_read_fd, child_write_fd)
        });
    }
    let child = command.spawn().map_err(BrowserError::Io)?;
    drop(child_read_owned);
    drop(child_write_owned);
    let transport = EngineTransport::Pipe(PipeTransport::from_tokio_pipes(
        parent_reader,
        parent_writer,
    ));
    Ok((transport, child))
}

/// Install the child ends of the CDP pipes on file descriptors 3 and 4 with blocking mode and
/// `FD_CLOEXEC` cleared.
#[cfg(unix)]
fn relocate_child_pipe_fds(
    child_read_fd: std::os::fd::RawFd,
    child_write_fd: std::os::fd::RawFd,
) -> std::io::Result<()> {
    relocate_pipe_fds_to(child_read_fd, child_write_fd, 3, 4)
}

/// Move two pipe descriptors onto the target descriptors safely, including when a source
/// descriptor already overlaps either target (for example `child_read_fd == 4` or
/// `child_write_fd == 3`). Both sources are duplicated to high descriptors before either target
/// is overwritten, so swapping or self-referential moves never leave a stale duplicate.
#[cfg(unix)]
fn relocate_pipe_fds_to(
    source_read_fd: std::os::fd::RawFd,
    source_write_fd: std::os::fd::RawFd,
    read_target: std::os::fd::RawFd,
    write_target: std::os::fd::RawFd,
) -> std::io::Result<()> {
    unsafe {
        let high_in = libc::fcntl(source_read_fd, libc::F_DUPFD, 10);
        if high_in < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let high_out = libc::fcntl(source_write_fd, libc::F_DUPFD, 10);
        if high_out < 0 {
            let error = std::io::Error::last_os_error();
            libc::close(high_in);
            return Err(error);
        }
        if libc::dup2(high_in, read_target) < 0 {
            let error = std::io::Error::last_os_error();
            libc::close(high_in);
            libc::close(high_out);
            return Err(error);
        }
        if libc::dup2(high_out, write_target) < 0 {
            let error = std::io::Error::last_os_error();
            libc::close(high_in);
            libc::close(high_out);
            return Err(error);
        }
        libc::close(high_in);
        libc::close(high_out);
        configure_child_cdp_fd(read_target)?;
        configure_child_cdp_fd(write_target)
    }
}

/// Clear `O_NONBLOCK` and `FD_CLOEXEC` so Chrome sees blocking, inheritable pipe descriptors.
#[cfg(unix)]
fn configure_child_cdp_fd(fd: std::os::fd::RawFd) -> std::io::Result<()> {
    unsafe {
        let status = libc::fcntl(fd, libc::F_GETFL);
        if status < 0 {
            return Err(std::io::Error::last_os_error());
        }
        if status & libc::O_NONBLOCK != 0
            && libc::fcntl(fd, libc::F_SETFL, status & !libc::O_NONBLOCK) < 0
        {
            return Err(std::io::Error::last_os_error());
        }
        if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

async fn spawn_with_loopback_ws(
    executable: &Path,
    args: &[String],
    profile_dir: &Path,
) -> BrowserResult<(EngineTransport, tokio::process::Child)> {
    let mut command = tokio::process::Command::new(executable);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    // Keep process-group cleanup (`kill(-pid)`) working in the loopback test mode too.
    #[cfg(unix)]
    unsafe {
        command.pre_exec(|| {
            if setsid() < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = command.spawn().map_err(BrowserError::Io)?;
    let pid = child.id().unwrap_or(0);
    let port_file = profile_dir.join("DevToolsActivePort");
    let deadline = Instant::now() + HANDSHAKE_TIMEOUT;
    loop {
        if let Ok(contents) = tokio::fs::read_to_string(&port_file).await {
            let mut lines = contents.lines();
            if let (Some(port), Some(path)) = (lines.next(), lines.next()) {
                let url = format!("ws://127.0.0.1:{port}{path}");
                match LoopbackWsTransport::connect(&url).await {
                    Ok(transport) => return Ok((EngineTransport::Websocket(transport), child)),
                    Err(error) => {
                        tracing::debug!(%error, "loopback WebSocket connect retry");
                    }
                }
            }
        }
        if Instant::now() >= deadline {
            terminate_spawned_child(&mut child, pid).await;
            return Err(BrowserError::Cdp(
                "Chrome DevTools endpoint did not become ready".to_owned(),
            ));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn terminate_spawned_child(child: &mut tokio::process::Child, pid: u32) {
    #[cfg(unix)]
    {
        unsafe {
            kill(-(pid as i32), SIGTERM);
        }
        let _ = tokio::time::timeout(Duration::from_millis(500), child.wait()).await;
        if child.try_wait().ok().flatten().is_none() {
            unsafe {
                kill(-(pid as i32), SIGKILL);
            }
            let _ = child.kill().await;
        }
    }
    #[cfg(not(unix))]
    {
        let _ = child.kill().await;
    }
}

async fn cleanup_profile_orphan(profile_dir: &Path) {
    let pid_file = profile_dir.join(".braid-chrome.pid");
    let Ok(contents) = tokio::fs::read_to_string(&pid_file).await else {
        return;
    };
    let parsed: Value = serde_json::from_str(&contents).unwrap_or(Value::Null);
    let pid = parsed
        .get("pid")
        .and_then(Value::as_u64)
        .and_then(|pid| i32::try_from(pid).ok())
        .unwrap_or(0);
    #[cfg(unix)]
    if pid > 1 && orphan_matches_profile(pid, profile_dir) {
        unsafe {
            kill(-pid, SIGTERM);
        }
        let deadline = Instant::now() + TERMINATE_GRACE;
        while Instant::now() < deadline && process_exists(pid) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        if process_exists(pid) {
            unsafe {
                kill(-pid, SIGKILL);
            }
        }
    }
    let _ = tokio::fs::remove_file(&pid_file).await;
}

#[cfg(unix)]
fn process_exists(pid: i32) -> bool {
    unsafe { kill(pid, 0) == 0 }
}

#[cfg(unix)]
fn orphan_matches_profile(pid: i32, profile_dir: &Path) -> bool {
    let output = std::process::Command::new("ps")
        .arg("-p")
        .arg(pid.to_string())
        .arg("-o")
        .arg("command=")
        .output();
    output
        .ok()
        .map(|output| {
            let command = String::from_utf8_lossy(&output.stdout);
            command.contains(&profile_dir.display().to_string())
        })
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn process_exists(_pid: i32) -> bool {
    false
}

#[cfg(all(test, unix))]
mod pipe_fd_tests {
    use super::*;
    use std::os::fd::RawFd;

    struct FdGuard(Vec<RawFd>);

    impl FdGuard {
        fn track(&mut self, fd: RawFd) {
            self.0.push(fd);
        }

        fn untrack(&mut self, fd: RawFd) {
            self.0.retain(|tracked| *tracked != fd);
        }
    }

    impl Drop for FdGuard {
        fn drop(&mut self) {
            for fd in self.0.drain(..) {
                unsafe {
                    libc::close(fd);
                }
            }
        }
    }

    fn make_pipe(guard: &mut FdGuard) -> (RawFd, RawFd) {
        let mut fds = [-1; 2];
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        guard.track(fds[0]);
        guard.track(fds[1]);
        (fds[0], fds[1])
    }

    /// Move `fd` onto `target`, closing the original descriptor.
    fn move_fd(fd: RawFd, target: RawFd, guard: &mut FdGuard) {
        if fd == target {
            return;
        }
        assert_eq!(unsafe { libc::dup2(fd, target) }, target);
        guard.untrack(fd);
        guard.track(target);
        unsafe {
            libc::close(fd);
        }
    }

    fn make_nonblocking_cloexec(fd: RawFd) {
        unsafe {
            let status = libc::fcntl(fd, libc::F_GETFL);
            assert!(status >= 0);
            assert_eq!(libc::fcntl(fd, libc::F_SETFL, status | libc::O_NONBLOCK), 0);
            assert_eq!(libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC), 0);
        }
    }

    fn assert_blocking_inheritable(fd: RawFd) {
        unsafe {
            let status = libc::fcntl(fd, libc::F_GETFL);
            assert!(status >= 0);
            assert_eq!(status & libc::O_NONBLOCK, 0);
            let fd_flags = libc::fcntl(fd, libc::F_GETFD);
            assert!(fd_flags >= 0);
            assert_eq!(fd_flags & libc::FD_CLOEXEC, 0);
        }
    }

    fn roundtrip(write_fd: RawFd, read_fd: RawFd, message: &[u8]) {
        let written = unsafe {
            libc::write(
                write_fd,
                message.as_ptr().cast::<libc::c_void>(),
                message.len(),
            )
        };
        assert_eq!(written, message.len() as isize);
        let mut buffer = [0u8; 32];
        let read = unsafe {
            libc::read(
                read_fd,
                buffer.as_mut_ptr().cast::<libc::c_void>(),
                buffer.len(),
            )
        };
        assert_eq!(read, message.len() as isize);
        assert_eq!(&buffer[..message.len()], message);
    }

    #[test]
    fn relocate_clears_nonblocking_and_cloexec_when_sources_already_are_targets() {
        let mut guard = FdGuard(Vec::new());
        let (r_in, w_in) = make_pipe(&mut guard);
        let (r_out, w_out) = make_pipe(&mut guard);
        move_fd(r_in, 60, &mut guard);
        move_fd(w_out, 61, &mut guard);
        make_nonblocking_cloexec(60);
        make_nonblocking_cloexec(61);

        relocate_pipe_fds_to(60, 61, 60, 61).expect("relocation succeeds");

        assert_blocking_inheritable(60);
        assert_blocking_inheritable(61);
        roundtrip(w_in, 60, b"to-chrome");
        roundtrip(61, r_out, b"from-chrome");
    }

    #[test]
    fn relocate_swaps_overlapping_sources_without_clobbering_either_direction() {
        let mut guard = FdGuard(Vec::new());
        let (r_in, w_in) = make_pipe(&mut guard);
        let (r_out, w_out) = make_pipe(&mut guard);
        // child_read source sits on target 63 while child_write source sits on target 62.
        move_fd(r_in, 63, &mut guard);
        move_fd(w_out, 62, &mut guard);
        make_nonblocking_cloexec(63);
        make_nonblocking_cloexec(62);

        relocate_pipe_fds_to(63, 62, 62, 63).expect("relocation succeeds");

        assert_blocking_inheritable(62);
        assert_blocking_inheritable(63);
        roundtrip(w_in, 62, b"swapped-to-chrome");
        roundtrip(63, r_out, b"swapped-from-chrome");
    }
}

#[cfg(test)]
mod navigation_state_tests {
    use super::*;

    #[test]
    fn navigation_state_from_cdp_tolerates_detached_error_page() {
        assert_eq!(
            navigation_state_from_cdp(
                Err(BrowserError::Cdp(
                    "Page.getNavigationHistory failed (-32000): Not attached to an active page"
                        .to_owned(),
                )),
                125,
            )
            .expect("detached error page yields empty history"),
            (false, false, 125)
        );
        assert_eq!(
            navigation_state_from_cdp(
                Ok(json!({
                    "currentIndex": 1,
                    "entries": [{ "id": 1 }, { "id": 2 }, { "id": 3 }],
                })),
                150,
            )
            .expect("history derived"),
            (true, true, 150)
        );
        assert!(matches!(
            navigation_state_from_cdp(Err(BrowserError::Cdp("other".to_owned())), 100),
            Err(BrowserError::Cdp(_))
        ));
    }
}

#[cfg(test)]
mod find_and_zoom_script_tests {
    use super::*;

    #[test]
    fn find_script_embeds_an_escaped_query_and_direction() {
        let script = find_in_page_script("a\"b\\c</script>\n", false, true);
        assert!(script.contains(r#"const query = "a\"b\\c</script>\n";"#));
        assert!(script.contains("const findNext = true;"));
        assert!(script.contains("const direction = -1;"));
        assert!(script.contains("CSS.highlights.set('braid-find'"));
        assert!(script.contains("CSS.highlights.set('braid-find-active'"));
        assert!(script.contains("__braid-find-style"));
        assert!(script.contains("document.createTreeWalker"));
        assert!(!script.contains("__BRAID_FIND_"));
    }

    #[test]
    fn find_result_parsing_rejects_malformed_values() {
        assert_eq!(parse_find_result("0:0").unwrap(), (0, 0));
        assert_eq!(parse_find_result("12:3").unwrap(), (12, 3));
        assert!(matches!(
            parse_find_result("nope"),
            Err(BrowserError::Cdp(_))
        ));
        assert!(matches!(
            parse_find_result("x:1"),
            Err(BrowserError::Cdp(_))
        ));
    }

    #[test]
    fn zoom_scripts_apply_layout_zoom_and_persist_across_documents() {
        assert!(apply_zoom_script(100).contains("removeProperty('zoom')"));
        assert!(apply_zoom_script(150).contains("setProperty('zoom', '1.5')"));
        assert!(apply_zoom_script(133).contains("setProperty('zoom', '1.33')"));
        let persist = zoom_persist_script(125);
        assert!(persist.contains("setProperty('zoom', '1.25')"));
        assert!(persist.contains("DOMContentLoaded"));
        assert!(persist.contains("apply();"));
    }

    #[test]
    fn sanitize_favicon_url_allows_http_and_safe_small_data_images_only() {
        assert_eq!(
            sanitize_favicon_url("https://example.com/favicon.ico").as_deref(),
            Some("https://example.com/favicon.ico")
        );
        assert_eq!(
            sanitize_favicon_url("http://127.0.0.1:3000/icon.png").as_deref(),
            Some("http://127.0.0.1:3000/icon.png")
        );
        assert_eq!(
            sanitize_favicon_url("data:image/png;base64,iVBORw0KGgo=").as_deref(),
            Some("data:image/png;base64,iVBORw0KGgo=")
        );
        assert_eq!(sanitize_favicon_url("javascript:alert(1)"), None);
        assert_eq!(sanitize_favicon_url("file:///etc/passwd"), None);
        assert_eq!(
            sanitize_favicon_url("data:text/html,<script>1</script>"),
            None
        );
        assert_eq!(
            sanitize_favicon_url("data:image/svg+xml,<svg onload=alert(1)><script></script></svg>"),
            None
        );
        let oversized = format!("https://example.com/{}", "a".repeat(2100));
        assert_eq!(sanitize_favicon_url(&oversized), None);
    }

    #[test]
    fn mute_scripts_toggle_audio_and_video_elements() {
        assert!(apply_mute_script(true).contains("const muted = true;"));
        assert!(apply_mute_script(false).contains("const muted = false;"));
        assert!(apply_mute_script(true).contains("audio, video"));
        assert!(mute_persist_script().contains("MutationObserver"));
    }
}

/// Maximum serialized byte length retained for one `ScriptEvaluate` result.
const MAX_SCRIPT_RESULT_BYTES: usize = 8192;

#[derive(Debug, Clone, Copy, PartialEq)]
struct ScreenshotClip {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

/// Map a wire mouse button name to CDP `(button, buttons)` values.
pub(crate) fn cdp_mouse_button(button: Option<&str>) -> (&'static str, u32) {
    match button
        .map(|value| value.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("right") => ("right", 2),
        Some("middle") => ("middle", 4),
        _ => ("left", 1),
    }
}

/// Map wire keyboard modifier names into the CDP `Input.dispatchKeyEvent.modifiers` bitmask.
pub(crate) fn cdp_key_modifiers(modifiers: &[String]) -> u32 {
    let mut mask = 0u32;
    for modifier in modifiers {
        match modifier.trim().to_ascii_lowercase().as_str() {
            "alt" | "option" => mask |= 1,
            "ctrl" | "control" => mask |= 2,
            "meta" | "cmd" | "command" => mask |= 4,
            "shift" => mask |= 8,
            _ => {}
        }
    }
    mask
}

/// Evaluate one read-only grab script in the page and return its serialized JSON string.
async fn evaluate_grab_script(
    client: &EngineClient,
    cdp_session_id: &str,
    script: String,
    label: &str,
) -> BrowserResult<String> {
    let result = client
        .send_command(
            "Runtime.evaluate",
            json!({
                "expression": script,
                "returnByValue": true,
                "awaitPromise": false,
            }),
            Some(cdp_session_id),
        )
        .await?;
    result
        .pointer("/result/value")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| BrowserError::Cdp(format!("{label} script returned no serialized result")))
}

/// Capture a PNG clipped to the grabbed element's page-space rectangle.
async fn capture_element_clip(
    client: &EngineClient,
    cdp_session_id: &str,
    clip: GrabElementClip,
) -> BrowserResult<Option<Vec<u8>>> {
    let params = build_screenshot_params(
        true,
        Some(ScreenshotClip {
            x: clip.x,
            y: clip.y,
            width: clip.width,
            height: clip.height,
        }),
    );
    let result = client
        .send_command("Page.captureScreenshot", params, Some(cdp_session_id))
        .await?;
    let encoded = result
        .get("data")
        .and_then(Value::as_str)
        .ok_or_else(|| BrowserError::Cdp("Page.captureScreenshot returned no data".to_owned()))?;
    Ok(Some(base64_decode(encoded).map_err(BrowserError::Cdp)?))
}

/// Build the parameter object for `Page.captureScreenshot`.
fn build_screenshot_params(full_page: bool, clip: Option<ScreenshotClip>) -> Value {
    let mut params = json!({
        "format": "png",
        "fromSurface": true,
        "captureBeyondViewport": full_page,
    });
    if let Some(clip) = clip
        && let Some(object) = params.as_object_mut()
    {
        object.insert(
            "clip".to_owned(),
            json!({
                "x": clip.x,
                "y": clip.y,
                "width": clip.width,
                "height": clip.height,
                "scale": 1,
            }),
        );
    }
    params
}

/// Build the JS evaluated to select matching options on a `<select>` element at `(x, y)`.
fn select_element_script(x: f64, y: f64, values: &[String]) -> String {
    let values_json = serde_json::to_string(values).unwrap_or_else(|_| "[]".to_owned());
    format!(
        r#"(() => {{
            const x = {x};
            const y = {y};
            const values = {values_json};
            const target = document.elementFromPoint(x, y);
            const select = target && (target.tagName === 'SELECT' ? target : target.closest('select'));
            if (!select) {{
                return JSON.stringify({{ ok: false, error: 'no <select> element at target point' }});
            }}
            const wanted = new Set(values);
            let matched = 0;
            for (const option of Array.from(select.options)) {{
                const hit = wanted.has(option.value) || wanted.has(option.text);
                if (select.multiple) {{
                    option.selected = hit;
                    if (hit) matched += 1;
                }} else if (hit && matched === 0) {{
                    option.selected = true;
                    matched += 1;
                }} else {{
                    option.selected = false;
                }}
            }}
            if (matched === 0 && values.length > 0) {{
                return JSON.stringify({{ ok: false, error: 'no matching <option> found' }});
            }}
            select.dispatchEvent(new Event('input', {{ bubbles: true }}));
            select.dispatchEvent(new Event('change', {{ bubbles: true }}));
            const selected = Array.from(select.selectedOptions).map(o => o.value);
            return JSON.stringify({{ ok: true, selected }});
        }})()"#
    )
}

fn parse_select_result(raw: &str) -> BrowserResult<Vec<String>> {
    let parsed: Value = serde_json::from_str(raw).map_err(|error| {
        BrowserError::Cdp(format!("select script returned invalid JSON: {error}"))
    })?;
    if !parsed.get("ok").and_then(Value::as_bool).unwrap_or(false) {
        let message = parsed
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("select action failed");
        return Err(BrowserError::InvalidRequest(message.to_owned()));
    }
    let selected = parsed
        .get("selected")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    Ok(selected)
}

/// Format a CDP `Runtime.evaluate` payload into a bounded string, surfacing JS exceptions as errors.
fn format_script_evaluate_result(eval: &Value) -> BrowserResult<String> {
    if let Some(exception) = eval.get("exceptionDetails") {
        let detail = exception
            .pointer("/exception/description")
            .and_then(Value::as_str)
            .or_else(|| exception.get("text").and_then(Value::as_str))
            .unwrap_or("uncaught script exception");
        return Err(BrowserError::Cdp(format!(
            "script evaluation failed: {}",
            truncate_utf8_bytes(detail, 1024)
        )));
    }
    let serialized = if let Some(value) = eval.pointer("/result/value") {
        serde_json::to_string(value).unwrap_or_else(|_| "null".to_owned())
    } else if let Some(description) = eval.pointer("/result/description").and_then(Value::as_str) {
        description.to_owned()
    } else if let Some(kind) = eval.pointer("/result/type").and_then(Value::as_str) {
        kind.to_owned()
    } else {
        "undefined".to_owned()
    };
    Ok(truncate_utf8_bytes(&serialized, MAX_SCRIPT_RESULT_BYTES))
}

#[cfg(test)]
mod input_and_action_helper_tests {
    use super::*;

    #[test]
    fn mouse_button_mapping_covers_left_right_middle_and_defaults() {
        let cases = [
            (None, ("left", 1)),
            (Some(""), ("left", 1)),
            (Some("left"), ("left", 1)),
            (Some("LEFT"), ("left", 1)),
            (Some("right"), ("right", 2)),
            (Some(" Right "), ("right", 2)),
            (Some("middle"), ("middle", 4)),
            (Some("MIDDLE"), ("middle", 4)),
            (Some("unknown"), ("left", 1)),
        ];
        for (input, expected) in cases {
            assert_eq!(cdp_mouse_button(input), expected, "input={input:?}");
        }
    }

    #[test]
    fn key_modifiers_bitmask_covers_single_combined_and_aliases() {
        let cases: &[(&[&str], u32)] = &[
            (&[], 0),
            (&["alt"], 1),
            (&["Option"], 1),
            (&["ctrl"], 2),
            (&["Control"], 2),
            (&["meta"], 4),
            (&["cmd"], 4),
            (&["Command"], 4),
            (&["shift"], 8),
            (&["ctrl", "shift"], 2 | 8),
            (&["Meta", "Alt", "Shift", "Control"], 1 | 2 | 4 | 8),
            (&["CMD", "cmd", "unknown", " Shift "], 4 | 8),
        ];
        for (input, expected) in cases {
            let owned: Vec<String> = input.iter().map(|s| (*s).to_owned()).collect();
            assert_eq!(cdp_key_modifiers(&owned), *expected, "input={input:?}");
        }
    }

    #[test]
    fn png_dimensions_reads_ihdr_and_rejects_non_png() {
        let png = solid_color_png(12, 7, [1, 2, 3]);
        assert_eq!(png_dimensions(&png), Some((12, 7)));
        assert_eq!(png_dimensions(b"not a png"), None);
        assert_eq!(png_dimensions(&png[..16]), None);
    }

    fn jpeg_with_sof(marker: u8, width: u16, height: u16) -> Vec<u8> {
        let mut bytes = vec![0xFF, 0xD8];
        // APP0 segment (length 16 includes the 2 length bytes).
        bytes.extend_from_slice(&[0xFF, 0xE0, 0x00, 0x10]);
        bytes.extend_from_slice(&[0u8; 14]);
        // SOF segment (length 17 includes the 2 length bytes).
        bytes.extend_from_slice(&[0xFF, marker, 0x00, 0x11, 0x08]);
        bytes.extend_from_slice(&height.to_be_bytes());
        bytes.extend_from_slice(&width.to_be_bytes());
        bytes.extend_from_slice(&[0x03, 1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1]);
        bytes.extend_from_slice(&[0xFF, 0xD9]);
        bytes
    }

    #[test]
    fn jpeg_dimensions_reads_sof_and_rejects_malformed_input() {
        for marker in [0xC0u8, 0xC1, 0xC2, 0xC3, 0xC5, 0xC9, 0xCA] {
            assert_eq!(
                jpeg_dimensions(&jpeg_with_sof(marker, 800, 600)),
                Some((800, 600)),
                "SOF marker {marker:#x}"
            );
        }
        assert_eq!(jpeg_dimensions(&MASKED_SCREENCAST_JPEG), Some((16, 16)));
        assert_eq!(jpeg_dimensions(b""), None);
        assert_eq!(jpeg_dimensions(b"not a jpeg"), None);
        assert_eq!(jpeg_dimensions(&[0xFF, 0xD8]), None);
        assert_eq!(jpeg_dimensions(&jpeg_with_sof(0xC0, 0, 600)), None);
        assert_eq!(jpeg_dimensions(&jpeg_with_sof(0xC0, 800, 0)), None);
        let truncated = jpeg_with_sof(0xC0, 800, 600);
        assert_eq!(jpeg_dimensions(&truncated[..20]), None);
        // Bad segment length must not panic or read past the buffer.
        assert_eq!(
            jpeg_dimensions(&[0xFF, 0xD8, 0xFF, 0xC0, 0xFF, 0xFF, 0x08]),
            None
        );
    }

    #[test]
    fn frame_dimensions_prefer_payload_over_anomalous_metadata() {
        let config = ScreencastConfig {
            dpr_x100: 200,
            ..ScreencastConfig::default()
        };
        let anomalous = json!({ "deviceWidth": 533.0, "deviceHeight": 400.0 });
        assert_eq!(
            incoming_frame_dimensions(Some((800, 600)), &anomalous, &config, false),
            (800, 600)
        );
        assert_eq!(
            incoming_frame_dimensions(None, &anomalous, &config, false),
            (1066, 800)
        );
        // Sensitive masked frames keep the metadata-derived dimensions.
        assert_eq!(
            incoming_frame_dimensions(Some((16, 16)), &anomalous, &config, true),
            (1066, 800)
        );
        assert_eq!(
            incoming_frame_dimensions(None, &json!({}), &config, false),
            (config.max_width, config.max_height)
        );
    }

    #[test]
    fn screenshot_params_include_clip_when_element_bounds_supplied() {
        let viewport = build_screenshot_params(false, None);
        assert_eq!(viewport["format"], json!("png"));
        assert_eq!(viewport["captureBeyondViewport"], json!(false));
        assert!(viewport.get("clip").is_none());

        let clipped = build_screenshot_params(
            true,
            Some(ScreenshotClip {
                x: 12.0,
                y: 24.0,
                width: 120.0,
                height: 40.0,
            }),
        );
        assert_eq!(clipped["captureBeyondViewport"], json!(true));
        assert_eq!(
            clipped["clip"],
            json!({
                "x": 12.0,
                "y": 24.0,
                "width": 120.0,
                "height": 40.0,
                "scale": 1,
            })
        );
    }

    #[test]
    fn select_script_and_result_parser_handle_success_and_errors() {
        let script = select_element_script(50.0, 80.0, &["us".to_owned(), "cn".to_owned()]);
        assert!(script.contains(r#"const values = ["us","cn"];"#));
        assert!(script.contains("new Event('input'"));
        assert!(script.contains("new Event('change'"));

        assert_eq!(
            parse_select_result(r#"{"ok":true,"selected":["us"]}"#).unwrap(),
            vec!["us".to_owned()]
        );
        assert!(matches!(
            parse_select_result(r#"{"ok":false,"error":"no <select> element at target point"}"#),
            Err(BrowserError::InvalidRequest(_))
        ));
        assert!(matches!(
            parse_select_result("not-json"),
            Err(BrowserError::Cdp(_))
        ));
    }

    #[test]
    fn script_evaluate_formatter_serializes_truncates_and_surfaces_exceptions() {
        assert_eq!(
            format_script_evaluate_result(&json!({
                "result": { "type": "object", "value": { "sum": 42 } }
            }))
            .unwrap(),
            r#"{"sum":42}"#
        );
        assert_eq!(
            format_script_evaluate_result(&json!({ "result": { "type": "undefined" } })).unwrap(),
            "undefined"
        );
        let err = format_script_evaluate_result(&json!({
            "exceptionDetails": {
                "text": "Uncaught",
                "exception": { "description": "ReferenceError: boom is not defined" }
            }
        }))
        .unwrap_err();
        assert!(
            matches!(err, BrowserError::Cdp(ref msg) if msg.contains("ReferenceError")),
            "unexpected error: {err:?}"
        );

        // Multi-byte UTF-8 truncation must never panic or exceed 8192 bytes.
        let huge = "你".repeat(4000);
        let truncated = format_script_evaluate_result(&json!({
            "result": { "type": "string", "value": huge }
        }))
        .unwrap();
        assert!(truncated.len() <= MAX_SCRIPT_RESULT_BYTES);
        assert!(truncated.is_char_boundary(truncated.len()));
    }
}
