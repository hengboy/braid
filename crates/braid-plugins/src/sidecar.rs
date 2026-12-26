//! Language-agnostic NDJSON JSON-RPC sidecar subprocess manager.
//!
//! The transport is full-duplex and multiplexed: one background task reads bounded NDJSON frames
//! from stdout, one task drains a bounded stdin writer queue, and one task observes process exit.
//! Host requests and sidecar callbacks are matched by canonical JSON id.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use braid_protocol::plugin::{
    PluginCommandInvokeRequest, PluginCommandInvokeResponse, PluginPanelActionResponse,
    PluginUiDialog, PluginUiNavigation, PluginUiToast, PluginUiTreeNode,
};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{Semaphore, mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::{Instant, timeout, timeout_at};

use crate::error::{PluginError, PluginResult};

/// Default request timeout for sidecar RPC methods other than deactivate.
pub const DEFAULT_SIDECAR_TIMEOUT: Duration = std::time::Duration::from_secs(10);
/// Timeout applied to one sidecar-to-host callback.
pub const CALLBACK_TIMEOUT: Duration = std::time::Duration::from_secs(5);
/// Maximum size of one NDJSON frame in either direction.
pub const MAX_FRAME_BYTES: usize = 1024 * 1024;
/// Maximum concurrent host-to-sidecar in-flight requests.
pub const MAX_INFLIGHT_HOST_REQUESTS: usize = 16;
/// Maximum concurrent sidecar-to-host callbacks.
pub const MAX_INFLIGHT_CALLBACKS: usize = 16;
/// Grace window granted to a sidecar during `deactivate` before group termination.
pub const DEACTIVATE_GRACE: Duration = std::time::Duration::from_secs(2);

/// JSON-RPC error returned by the sidecar or produced by a host callback.
#[derive(Debug, Clone)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    pub data: Option<Value>,
}

/// Why one sidecar transport ended.
#[derive(Debug, Clone)]
pub struct SidecarTermination {
    pub message: String,
    pub restartable: bool,
}

/// Host handler answering sidecar callbacks and notifications.
#[async_trait::async_trait]
pub trait SidecarHostHandler: Send + Sync {
    async fn handle_request(&self, method: &str, params: Value) -> Result<Value, RpcError>;
    async fn handle_notification(&self, _method: &str, _params: Value) {}
}

/// Live process health of one sidecar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SidecarHealth {
    Running,
    Exited(Option<i32>),
    Error(String),
}

impl SidecarHealth {
    /// Whether the process is still running.
    pub fn is_running(&self) -> bool {
        matches!(self, Self::Running)
    }
}

/// Standard output payload for a sidecar panel render.
#[derive(Debug, Clone, Deserialize)]
struct RenderResult {
    #[serde(default)]
    title: String,
    #[serde(default)]
    nodes: Vec<PluginUiTreeNode>,
}

/// Standard output payload for `command.invoke`.
#[derive(Debug, Clone, Deserialize)]
struct CommandResult {
    #[serde(default)]
    ok: bool,
    #[serde(default)]
    result: Option<Value>,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    dialog: Option<PluginUiDialog>,
    #[serde(default)]
    close_dialog: bool,
    #[serde(default)]
    toast: Option<PluginUiToast>,
    #[serde(default)]
    navigation: Option<PluginUiNavigation>,
}

/// Shared transport state of one sidecar process.
struct Inner {
    plugin_key: String,
    root: PathBuf,
    data_dir: PathBuf,
    pid: Option<u32>,
    child: Mutex<Child>,
    stdin_tx: mpsc::Sender<String>,
    pending: Mutex<HashMap<String, oneshot::Sender<Result<Value, RpcError>>>>,
    next_id: AtomicU64,
    host_slots: Arc<Semaphore>,
    callback_slots: Arc<Semaphore>,
    termination_tx: watch::Sender<Option<SidecarTermination>>,
    termination: Mutex<Option<SidecarTermination>>,
    fatal: Mutex<Option<String>>,
    closing: AtomicBool,
    shutdown_tx: watch::Sender<bool>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
}

impl Inner {
    fn lock_child(&self) -> std::sync::MutexGuard<'_, Child> {
        self.child.lock().unwrap_or_else(|error| error.into_inner())
    }

    fn child_status(&self) -> std::io::Result<Option<ExitStatus>> {
        let mut child = self.lock_child();
        child.try_wait()
    }

    fn current_termination(&self) -> Option<SidecarTermination> {
        self.termination
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    fn set_fatal(&self, message: String) {
        *self.fatal.lock().unwrap_or_else(|error| error.into_inner()) = Some(message);
    }

    fn fatal_message(&self) -> Option<String> {
        self.fatal
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    fn kill_process_group(&self) {
        let mut child = self.lock_child();
        #[cfg(unix)]
        if let Some(pid) = self.pid {
            // The child was spawned into its own process group, so a negative pid reaches the
            // whole tree without touching the host process group.
            unsafe {
                libc::kill(-(pid as i32), libc::SIGKILL);
            }
        }
        let _ = child.start_kill();
    }

    async fn terminate_process_group(&self) {
        self.kill_process_group();
        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            match self.child_status() {
                Ok(Some(_)) => break,
                _ => {}
            }
            if Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    fn finish(&self, termination: SidecarTermination) {
        let mut slot = self
            .termination
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if slot.is_some() {
            return;
        }
        let termination = if self.closing.load(Ordering::SeqCst) && termination.restartable {
            SidecarTermination {
                message: format!("sidecar for {} deactivated", self.plugin_key),
                restartable: false,
            }
        } else {
            termination
        };
        *slot = Some(termination.clone());
        let _ = self.termination_tx.send(Some(termination.clone()));
        drop(slot);
        let drained: Vec<oneshot::Sender<Result<Value, RpcError>>> = {
            let mut pending = self
                .pending
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            pending.drain().map(|(_, sender)| sender).collect()
        };
        for sender in drained {
            let _ = sender.send(Err(RpcError {
                code: -32000,
                message: termination.message.clone(),
                data: None,
            }));
        }
    }

    fn build_outbound(&self, envelope: &Value) -> Result<String, String> {
        let mut payload = serde_json::to_string(envelope)
            .map_err(|error| format!("cannot serialize sidecar frame: {error}"))?;
        if payload.len() > MAX_FRAME_BYTES {
            return Err(format!(
                "outbound frame exceeds the limit of {MAX_FRAME_BYTES} bytes"
            ));
        }
        payload.push('\n');
        Ok(payload)
    }

    async fn send_response(&self, id: Value, result: Option<Value>, error: Option<RpcError>) {
        let mut envelope = Map::new();
        envelope.insert("jsonrpc".into(), json!("2.0"));
        envelope.insert("id".into(), id.clone());
        match (result, error) {
            (Some(result), _) => {
                envelope.insert("result".into(), result);
            }
            (None, error) => {
                let error = error.unwrap_or(RpcError {
                    code: -32000,
                    message: "callback_failed".into(),
                    data: None,
                });
                envelope.insert("error".into(), rpc_error_to_json(&error));
            }
        }
        let frame = match self.build_outbound(&Value::Object(envelope)) {
            Ok(frame) => frame,
            Err(_) => {
                let mut envelope = Map::new();
                envelope.insert("jsonrpc".into(), json!("2.0"));
                envelope.insert("id".into(), id);
                envelope.insert(
                    "error".into(),
                    rpc_error_to_json(&RpcError {
                        code: -32000,
                        message: "response_too_large".into(),
                        data: None,
                    }),
                );
                match self.build_outbound(&Value::Object(envelope)) {
                    Ok(frame) => frame,
                    Err(_) => return,
                }
            }
        };
        let _ = self.stdin_tx.send(frame).await;
    }

    fn handle_inbound(
        self: &Arc<Self>,
        frame: &[u8],
        handler: Option<Arc<dyn SidecarHostHandler>>,
    ) {
        let text = String::from_utf8_lossy(frame);
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return;
        }
        let message: Value = match serde_json::from_str(trimmed) {
            Ok(message) => message,
            Err(_) => {
                tracing::debug!(
                    target: "braid_plugins::sidecar",
                    "ignoring non-JSON sidecar output line: {trimmed}"
                );
                return;
            }
        };
        let method = message
            .get("method")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let id = message.get("id").cloned().filter(|value| !value.is_null());
        match (method, id) {
            (Some(method), Some(id)) => {
                let params = message.get("params").cloned().unwrap_or(Value::Null);
                let inner = Arc::clone(self);
                tokio::spawn(async move {
                    run_callback(inner, handler, id, method, params).await;
                });
            }
            (Some(method), None) => {
                if let Some(handler) = handler {
                    let params = message.get("params").cloned().unwrap_or(Value::Null);
                    tokio::spawn(async move {
                        let _ = timeout(
                            CALLBACK_TIMEOUT,
                            handler.handle_notification(&method, params),
                        )
                        .await;
                    });
                }
            }
            (None, Some(id)) => {
                let key = canonical_json_id(&id);
                let sender = self
                    .pending
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .remove(&key);
                if let Some(sender) = sender {
                    let outcome = match message.get("error") {
                        Some(error) => Err(parse_rpc_error(error)),
                        None => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
                    };
                    let _ = sender.send(outcome);
                }
            }
            (None, None) => {
                tracing::debug!(
                    target: "braid_plugins::sidecar",
                    "ignoring sidecar message without method or id"
                );
            }
        }
    }
}

fn rpc_error_to_json(error: &RpcError) -> Value {
    let mut map = Map::new();
    map.insert("code".into(), json!(error.code));
    map.insert("message".into(), json!(error.message));
    if let Some(data) = &error.data {
        map.insert("data".into(), data.clone());
    }
    Value::Object(map)
}

fn parse_rpc_error(error: &Value) -> RpcError {
    let code = error.get("code").and_then(Value::as_i64).unwrap_or(-32000);
    let message = error
        .get("message")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| error.to_string());
    let data = error.get("data").cloned();
    RpcError {
        code,
        message,
        data,
    }
}

fn canonical_json_id(id: &Value) -> String {
    match id {
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        Value::Bool(flag) => flag.to_string(),
        other => other.to_string(),
    }
}

fn format_status(status: ExitStatus) -> String {
    status
        .code()
        .map(|code| code.to_string())
        .unwrap_or_else(|| "signal".into())
}

enum FrameError {
    Io(std::io::Error),
    TooLarge,
}

/// Read one newline-delimited frame without ever buffering more than `max` bytes.
async fn read_frame<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    max: usize,
) -> Result<Option<Vec<u8>>, FrameError> {
    let mut buffer = Vec::new();
    loop {
        let available = match reader.fill_buf().await {
            Ok(available) => available,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(FrameError::Io(error)),
        };
        if available.is_empty() {
            if buffer.is_empty() {
                return Ok(None);
            }
            return Ok(Some(buffer));
        }
        if let Some(position) = available.iter().position(|byte| *byte == b'\n') {
            if buffer.len() + position > max {
                reader.consume(position + 1);
                return Err(FrameError::TooLarge);
            }
            buffer.extend_from_slice(&available[..position]);
            reader.consume(position + 1);
            return Ok(Some(buffer));
        }
        let len = available.len();
        if buffer.len() + len > max {
            reader.consume(len);
            return Err(FrameError::TooLarge);
        }
        buffer.extend_from_slice(available);
        reader.consume(len);
    }
}

async fn run_callback(
    inner: Arc<Inner>,
    handler: Option<Arc<dyn SidecarHostHandler>>,
    id: Value,
    method: String,
    params: Value,
) {
    let permit = match Arc::clone(&inner.callback_slots).try_acquire_owned() {
        Ok(permit) => permit,
        Err(_) => {
            inner
                .send_response(
                    id,
                    None,
                    Some(RpcError {
                        code: -32000,
                        message: "too_many_callbacks".into(),
                        data: None,
                    }),
                )
                .await;
            return;
        }
    };
    let outcome = match handler {
        None => Err(RpcError {
            code: -32601,
            message: "method_not_found".into(),
            data: None,
        }),
        Some(handler) => {
            match timeout(CALLBACK_TIMEOUT, handler.handle_request(&method, params)).await {
                Err(_) => Err(RpcError {
                    code: -32000,
                    message: "callback_timeout".into(),
                    data: None,
                }),
                Ok(outcome) => outcome,
            }
        }
    };
    match outcome {
        Ok(result) => inner.send_response(id, Some(result), None).await,
        Err(error) => inner.send_response(id, None, Some(error)).await,
    }
    drop(permit);
}

async fn reader_task(
    inner: Arc<Inner>,
    stdout: tokio::process::ChildStdout,
    handler: Option<Arc<dyn SidecarHostHandler>>,
) {
    let mut reader = BufReader::new(stdout);
    loop {
        match read_frame(&mut reader, MAX_FRAME_BYTES).await {
            Ok(Some(frame)) => inner.handle_inbound(&frame, handler.clone()),
            Ok(None) => {
                let message = match inner.child_status() {
                    Ok(Some(status)) => format!(
                        "sidecar for {} exited unexpectedly with status {}",
                        inner.plugin_key,
                        format_status(status)
                    ),
                    _ => format!(
                        "sidecar for {} exited unexpectedly (stdout closed)",
                        inner.plugin_key
                    ),
                };
                inner.kill_process_group();
                inner.finish(SidecarTermination {
                    message,
                    restartable: true,
                });
                return;
            }
            Err(FrameError::TooLarge) => {
                let message = format!(
                    "sidecar for {}: frame exceeds the limit of {MAX_FRAME_BYTES} bytes",
                    inner.plugin_key
                );
                inner.set_fatal(message.clone());
                inner.kill_process_group();
                inner.finish(SidecarTermination {
                    message,
                    restartable: false,
                });
                return;
            }
            Err(FrameError::Io(error)) => {
                let message = format!(
                    "sidecar for {} exited unexpectedly: cannot read stdout: {error}",
                    inner.plugin_key
                );
                inner.kill_process_group();
                inner.finish(SidecarTermination {
                    message,
                    restartable: true,
                });
                return;
            }
        }
    }
}

async fn writer_task(inner: Arc<Inner>, mut stdin: ChildStdin, mut rx: mpsc::Receiver<String>) {
    while let Some(frame) = rx.recv().await {
        if let Err(error) = stdin.write_all(frame.as_bytes()).await {
            let message = format!(
                "sidecar for {} exited unexpectedly: cannot write stdin: {error}",
                inner.plugin_key
            );
            inner.kill_process_group();
            inner.finish(SidecarTermination {
                message,
                restartable: true,
            });
            return;
        }
        if let Err(error) = stdin.flush().await {
            let message = format!(
                "sidecar for {} exited unexpectedly: cannot flush stdin: {error}",
                inner.plugin_key
            );
            inner.kill_process_group();
            inner.finish(SidecarTermination {
                message,
                restartable: true,
            });
            return;
        }
    }
}

async fn monitor_task(inner: Arc<Inner>, mut shutdown_rx: watch::Receiver<bool>) {
    loop {
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(100)) => {}
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    return;
                }
                continue;
            }
        }
        if *shutdown_rx.borrow() {
            return;
        }
        match inner.child_status() {
            Ok(Some(status)) => {
                let message = format!(
                    "sidecar for {} exited unexpectedly with status {}",
                    inner.plugin_key,
                    format_status(status)
                );
                inner.kill_process_group();
                inner.finish(SidecarTermination {
                    message,
                    restartable: true,
                });
                return;
            }
            Ok(None) => {}
            Err(error) => {
                let message = format!(
                    "sidecar for {} exited unexpectedly: cannot inspect process: {error}",
                    inner.plugin_key
                );
                inner.finish(SidecarTermination {
                    message,
                    restartable: true,
                });
                return;
            }
        }
    }
}

/// One running sidecar child process with multiplexed JSON-RPC stdio transport.
pub struct SidecarClient {
    inner: Arc<Inner>,
}

impl SidecarClient {
    /// Spawn a sidecar from a validated plugin package.
    ///
    /// `.mjs` and `.js` entries run under `node`, `.sh` under `sh`, and every other entry is
    /// executed directly. The child receives only the allowlisted environment variables
    /// `BRAID_PLUGIN_KEY`, `BRAID_PLUGIN_DATA_DIR`, `BRAID_PLUGIN_ROOT` and `PATH`.
    pub async fn spawn(
        plugin_key: &str,
        root: &Path,
        main: &str,
        data_dir: &Path,
        handler: Option<Arc<dyn SidecarHostHandler>>,
    ) -> PluginResult<Self> {
        let main_path = root.join(main);
        let metadata = std::fs::symlink_metadata(&main_path).map_err(|error| {
            PluginError::Sidecar(format!(
                "cannot inspect main {}: {error}",
                main_path.display()
            ))
        })?;
        if !metadata.is_file() || metadata.file_type().is_symlink() {
            return Err(PluginError::Sidecar(format!(
                "sidecar main must be a regular file: {}",
                main_path.display()
            )));
        }
        let path_env = std::env::var("PATH").unwrap_or_default();
        let mut command = if main.ends_with(".mjs") || main.ends_with(".js") {
            let node = resolve_program("node", &path_env).unwrap_or_else(|| PathBuf::from("node"));
            let mut command = Command::new(node);
            command.arg(&main_path);
            command
        } else if main.ends_with(".sh") {
            let shell = resolve_program("sh", &path_env).unwrap_or_else(|| PathBuf::from("sh"));
            let mut command = Command::new(shell);
            command.arg(&main_path);
            command
        } else {
            Command::new(&main_path)
        };
        command
            .current_dir(root)
            .env_clear()
            .env("BRAID_PLUGIN_KEY", plugin_key)
            .env("BRAID_PLUGIN_DATA_DIR", data_dir)
            .env("BRAID_PLUGIN_ROOT", root)
            .env("PATH", &path_env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        {
            command.process_group(0);
        }
        let mut child = command.spawn().map_err(|error| {
            PluginError::Sidecar(format!(
                "cannot spawn sidecar for {plugin_key} ({}): {error}",
                main_path.display()
            ))
        })?;
        let pid = child.id();
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| PluginError::Sidecar("sidecar stdin unavailable".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| PluginError::Sidecar("sidecar stdout unavailable".into()))?;
        if let Some(stderr) = child.stderr.take() {
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    tracing::debug!(target: "braid_plugins::sidecar", "{line}");
                }
            });
        }
        let (stdin_tx, stdin_rx) = mpsc::channel::<String>(64);
        let (termination_tx, _) = watch::channel::<Option<SidecarTermination>>(None);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let inner = Arc::new(Inner {
            plugin_key: plugin_key.to_owned(),
            root: root.to_path_buf(),
            data_dir: data_dir.to_path_buf(),
            pid,
            child: Mutex::new(child),
            stdin_tx,
            pending: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            host_slots: Arc::new(Semaphore::new(MAX_INFLIGHT_HOST_REQUESTS)),
            callback_slots: Arc::new(Semaphore::new(MAX_INFLIGHT_CALLBACKS)),
            termination_tx,
            termination: Mutex::new(None),
            fatal: Mutex::new(None),
            closing: AtomicBool::new(false),
            shutdown_tx,
            tasks: Mutex::new(Vec::new()),
        });
        let reader = tokio::spawn(reader_task(Arc::clone(&inner), stdout, handler));
        let writer = tokio::spawn(writer_task(Arc::clone(&inner), stdin, stdin_rx));
        let monitor = tokio::spawn(monitor_task(Arc::clone(&inner), shutdown_rx));
        {
            let mut tasks = inner
                .tasks
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            tasks.push(reader);
            tasks.push(writer);
            tasks.push(monitor);
        }
        Ok(Self { inner })
    }

    /// Identifier of the plugin this process belongs to.
    pub fn plugin_key(&self) -> &str {
        &self.inner.plugin_key
    }

    /// Package root used to launch the sidecar.
    pub fn root(&self) -> &Path {
        &self.inner.root
    }

    /// Isolated plugin data directory passed to the sidecar.
    pub fn data_dir(&self) -> &Path {
        &self.inner.data_dir
    }

    /// Operating system process id, when available.
    pub fn pid(&self) -> Option<u32> {
        self.inner.pid
    }

    /// Poll process liveness without blocking.
    pub fn health(&self) -> SidecarHealth {
        if let Some(message) = self.inner.fatal_message() {
            return SidecarHealth::Error(message);
        }
        match self.inner.child_status() {
            Ok(None) => SidecarHealth::Running,
            Ok(Some(status)) => SidecarHealth::Exited(status.code()),
            Err(error) => SidecarHealth::Error(error.to_string()),
        }
    }

    /// Whether the child process is still running.
    pub fn is_running(&self) -> bool {
        self.health().is_running()
    }

    /// Send the `activate` JSON-RPC request and return acknowledged capabilities.
    pub async fn activate(&self, version: &str, settings: &Value) -> PluginResult<Vec<String>> {
        let params = json!({
            "plugin_key": self.inner.plugin_key,
            "version": version,
            "settings": settings,
            "data_dir": self.inner.data_dir,
        });
        let result = self
            .request("activate", params, DEFAULT_SIDECAR_TIMEOUT)
            .await?;
        let ok = result.get("ok").and_then(Value::as_bool).unwrap_or(false);
        if !ok {
            let message = result
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("sidecar rejected activate");
            return Err(PluginError::Sidecar(message.to_owned()));
        }
        let capabilities = result
            .get("capabilities_ack")
            .cloned()
            .map(serde_json::from_value::<Vec<String>>)
            .transpose()
            .map_err(|error| PluginError::Sidecar(format!("invalid capabilities_ack: {error}")))?
            .unwrap_or_default();
        Ok(capabilities)
    }

    /// Gracefully deactivate the sidecar and terminate its process group after the grace window.
    pub async fn deactivate(&self) {
        self.inner.closing.store(true, Ordering::SeqCst);
        let _ = self
            .request("deactivate", json!({}), DEACTIVATE_GRACE)
            .await;
        let deadline = Instant::now() + DEACTIVATE_GRACE;
        loop {
            if let Ok(Some(_)) = self.inner.child_status() {
                break;
            }
            if Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        if !matches!(self.inner.child_status(), Ok(Some(_))) {
            self.inner.terminate_process_group().await;
        }
        let _ = self.inner.shutdown_tx.send(true);
        let handles: Vec<JoinHandle<()>> = {
            let mut tasks = self
                .inner
                .tasks
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            tasks.drain(..).collect()
        };
        for handle in handles {
            handle.abort();
        }
        self.inner.finish(SidecarTermination {
            message: format!("sidecar for {} deactivated", self.inner.plugin_key),
            restartable: false,
        });
    }

    /// Render one dynamic panel through the sidecar.
    pub async fn render_panel(
        &self,
        panel_id: &str,
        context: &Value,
    ) -> PluginResult<(String, Vec<PluginUiTreeNode>)> {
        let result = self
            .request(
                "panel.render",
                json!({ "panel_id": panel_id, "context": context }),
                DEFAULT_SIDECAR_TIMEOUT,
            )
            .await?;
        let parsed: RenderResult = serde_json::from_value(result).map_err(|error| {
            PluginError::Sidecar(format!("invalid panel.render response: {error}"))
        })?;
        Ok((parsed.title, parsed.nodes))
    }

    /// Invoke one panel action through the sidecar.
    pub async fn panel_action(
        &self,
        panel_id: &str,
        action_id: &str,
        payload: Option<&Value>,
        context: &Value,
    ) -> PluginResult<PluginPanelActionResponse> {
        let params = json!({
            "panel_id": panel_id,
            "action_id": action_id,
            "payload": payload.cloned().unwrap_or(Value::Null),
            "context": context,
        });
        let result = self
            .request("panel.action", params, DEFAULT_SIDECAR_TIMEOUT)
            .await?;
        serde_json::from_value(result).map_err(|error| {
            PluginError::Sidecar(format!("invalid panel.action response: {error}"))
        })
    }

    /// Invoke one contributed command through the sidecar.
    pub async fn invoke_command(
        &self,
        command_id: &str,
        request: &PluginCommandInvokeRequest,
    ) -> PluginResult<PluginCommandInvokeResponse> {
        let params = json!({
            "command_id": command_id,
            "payload": request.payload.clone().unwrap_or(Value::Null),
            "project_id": request.project_id.clone(),
            "thread_id": request.thread_id.clone(),
            "scope": request.scope.clone(),
        });
        let result = self
            .request("command.invoke", params, DEFAULT_SIDECAR_TIMEOUT)
            .await?;
        let parsed: CommandResult = serde_json::from_value(result).map_err(|error| {
            PluginError::Sidecar(format!("invalid command.invoke response: {error}"))
        })?;
        let ok = parsed.ok;
        let message = if !ok && parsed.message.is_none() {
            Some(format!("command `{command_id}` failed"))
        } else {
            parsed.message
        };
        Ok(PluginCommandInvokeResponse {
            ok,
            message,
            result: parsed.result.filter(|value| !value.is_null()),
            dialog: parsed.dialog,
            close_dialog: parsed.close_dialog,
            toast: parsed.toast,
            navigation: parsed.navigation,
        })
    }

    /// Fire a JSON-RPC notification without waiting for a response or blocking the caller.
    pub async fn send_notification(&self, method: &str, params: Value) -> bool {
        let envelope = json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        });
        match self.inner.build_outbound(&envelope) {
            Ok(frame) => self.inner.stdin_tx.try_send(frame).is_ok(),
            Err(_) => false,
        }
    }

    /// Resolve when the transport ends or the process exits.
    pub async fn wait_termination(&self) -> SidecarTermination {
        let mut rx = self.inner.termination_tx.subscribe();
        loop {
            let current = {
                let guard = rx.borrow();
                (*guard).clone()
            };
            if let Some(termination) = current {
                return termination;
            }
            if rx.changed().await.is_err() {
                if let Some(termination) = self.inner.current_termination() {
                    return termination;
                }
                return SidecarTermination {
                    message: format!("sidecar for {} terminated", self.inner.plugin_key),
                    restartable: false,
                };
            }
        }
    }

    async fn request(
        &self,
        method: &str,
        params: Value,
        request_timeout: Duration,
    ) -> PluginResult<Value> {
        let inner = &self.inner;
        if let Some(termination) = inner.current_termination() {
            return Err(PluginError::Sidecar(termination.message));
        }
        match inner.child_status() {
            Ok(Some(status)) => {
                return Err(PluginError::Sidecar(format!(
                    "sidecar for {} exited unexpectedly with status {}",
                    inner.plugin_key,
                    format_status(status)
                )));
            }
            Ok(None) => {}
            Err(error) => {
                return Err(PluginError::Sidecar(format!(
                    "cannot inspect sidecar for {}: {error}",
                    inner.plugin_key
                )));
            }
        }
        let deadline = Instant::now() + request_timeout;
        let permit = match timeout_at(deadline, Arc::clone(&inner.host_slots).acquire_owned()).await
        {
            Ok(Ok(permit)) => permit,
            Ok(Err(_)) => {
                return Err(PluginError::Sidecar(format!(
                    "sidecar {} host request gate closed",
                    inner.plugin_key
                )));
            }
            Err(_) => {
                return Err(PluginError::Sidecar(format!(
                    "sidecar {} timed out waiting for {method}",
                    inner.plugin_key
                )));
            }
        };
        let id = format!("h-{}", inner.next_id.fetch_add(1, Ordering::SeqCst));
        let envelope = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        let frame = match inner.build_outbound(&envelope) {
            Ok(frame) => frame,
            Err(message) => {
                drop(permit);
                return Err(PluginError::Sidecar(format!(
                    "sidecar {} {method} failed: {message}",
                    inner.plugin_key
                )));
            }
        };
        let (sender, receiver) = oneshot::channel();
        inner
            .pending
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(id.clone(), sender);
        let send_outcome = match timeout_at(deadline, inner.stdin_tx.send(frame)).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(_)) => Err(format!(
                "cannot write {method} to sidecar {}: transport closed",
                inner.plugin_key
            )),
            Err(_) => Err(format!(
                "sidecar {} timed out waiting for {method}",
                inner.plugin_key
            )),
        };
        if let Err(message) = send_outcome {
            inner
                .pending
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .remove(&id);
            drop(permit);
            return Err(PluginError::Sidecar(message));
        }
        let outcome = match timeout_at(deadline, receiver).await {
            Err(_) => {
                inner
                    .pending
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .remove(&id);
                Err(PluginError::Sidecar(format!(
                    "sidecar {} timed out waiting for {method}",
                    inner.plugin_key
                )))
            }
            Ok(Err(_)) => {
                let message = inner
                    .current_termination()
                    .map(|termination| termination.message)
                    .unwrap_or_else(|| {
                        format!(
                            "sidecar {} closed while handling {method}",
                            inner.plugin_key
                        )
                    });
                Err(PluginError::Sidecar(message))
            }
            Ok(Ok(Ok(result))) => Ok(result),
            Ok(Ok(Err(error))) => Err(PluginError::Sidecar(format!(
                "sidecar {} returned error for {method}: {}",
                inner.plugin_key, error.message
            ))),
        };
        drop(permit);
        outcome
    }
}

fn resolve_program(program: &str, path_env: &str) -> Option<PathBuf> {
    if program.contains('/') {
        let candidate = PathBuf::from(program);
        return candidate.is_file().then_some(candidate);
    }
    for directory in std::env::split_paths(path_env) {
        let candidate = directory.join(program);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}
