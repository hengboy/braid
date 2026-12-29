//! NDJSON control channel between the Electron main process and this sidecar.
//!
//! Startup writes one ready line to stdout and flushes it. Requests arrive one JSON object per
//! stdin line and each answer is written as one JSON line on stdout, flushed immediately. The
//! notification consumer emits event lines on the same serialized channel; diagnostics never touch
//! stdout and go through the redacted file logger instead.
//!
//! During an application update the shell asks the sidecar to detach instead of shutting it down.
//! The sidecar then keeps the embedded host and its provider turns alive without a desktop client
//! attached, publishes an owner-only loopback attach record and accepts the next desktop process
//! over an authenticated control connection that hands back the same in-memory endpoint and
//! session token.

use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, BufReader, Stdout, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::LocalHostHandle;
use crate::commands;
use crate::notifications::{
    NotificationDraftWire, NotificationPreferences, NotificationPreferencesHandle,
};

/// File written under the host data directory only while the sidecar survives a desktop update.
const ATTACH_FILE_NAME: &str = "desktop-host-attach.json";
/// Schema version of the attach record.
const ATTACH_INFO_VERSION: u32 = 1;
/// Bound on accepting one new control connection handshake before dropping it.
const ATTACH_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// Owner-only loopback discovery record for a sidecar detached across an application update.
///
/// The record carries no session token: the authenticated attach handshake returns the live
/// in-memory endpoint only after the desktop process presents the record's separate attach token.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct AttachInfo {
    version: u32,
    pid: u32,
    port: u16,
    attach_token: String,
}

/// Path of the desktop update attach record under `data_dir`.
pub fn attach_info_path(data_dir: &Path) -> PathBuf {
    data_dir.join(ATTACH_FILE_NAME)
}

fn write_attach_info(path: &Path, info: &AttachInfo) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension(format!("tmp-{}", std::process::id()));
    let payload = format!(
        "{}\n",
        serde_json::to_string(info).map_err(io::Error::other)?
    );
    let _ = fs::remove_file(&temporary);
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temporary)?;
    file.write_all(payload.as_bytes())?;
    file.sync_all()?;
    drop(file);
    #[cfg(windows)]
    {
        let _ = fs::remove_file(path);
    }
    if let Err(error) = fs::rename(&temporary, path) {
        let _ = fs::remove_file(&temporary);
        return Err(error);
    }
    Ok(())
}

fn remove_attach_info(path: &Path) {
    let _ = fs::remove_file(path);
}

enum OutputTarget {
    Stdio(Stdout),
    Stream(TcpStream),
    Null,
}

/// Serialized, flushed line writer for the active protocol channel.
#[derive(Clone)]
pub struct Output {
    target: Arc<Mutex<OutputTarget>>,
}

impl Output {
    /// Wrap the process stdout.
    pub fn stdio() -> Self {
        Self {
            target: Arc::new(Mutex::new(OutputTarget::Stdio(io::stdout()))),
        }
    }

    fn set_stream(&self, stream: TcpStream) {
        let mut target = self
            .target
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *target = OutputTarget::Stream(stream);
    }

    fn clear_stream(&self) {
        let mut target = self
            .target
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *target = OutputTarget::Null;
    }

    /// Write one JSON value as a single line and flush it.
    pub fn write_value(&self, value: &Value) -> io::Result<()> {
        let mut target = self
            .target
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match &mut *target {
            OutputTarget::Stdio(stdout) => write_line(stdout, value),
            OutputTarget::Stream(stream) => write_line(stream, value),
            OutputTarget::Null => Ok(()),
        }
    }
}

fn write_line(writer: &mut dyn Write, value: &Value) -> io::Result<()> {
    serde_json::to_writer(&mut *writer, value).map_err(io::Error::other)?;
    writer.write_all(b"\n")?;
    writer.flush()
}

/// Build the startup/reattach handshake line.
pub fn ready_message(host: &LocalHostHandle, preferences: NotificationPreferences) -> Value {
    json!({
        "type": "ready",
        "endpoint": host.endpoint(),
        "descriptor": host.descriptor(),
        "desktop_environment": commands::desktop_environment(),
        "desktop_preferences": preferences,
    })
}

/// Build one notification event line payload.
pub fn notification_event(payload: &NotificationDraftWire) -> Value {
    json!({
        "type": "event",
        "event": "notification",
        "payload": payload,
    })
}

fn ok_response(id: Value, result: Value) -> Value {
    json!({ "id": id, "ok": true, "result": result })
}

fn error_response(id: Value, error: String) -> Value {
    json!({ "id": id, "ok": false, "error": error })
}

fn respond(id: Value, result: Result<Value, String>) -> Value {
    match result {
        Ok(result) => ok_response(id, result),
        Err(error) => error_response(id, error),
    }
}

fn response_id(response: &Value) -> Value {
    response.get("id").cloned().unwrap_or(Value::Null)
}

fn required_str<'a>(request: &'a Value, key: &str) -> Result<&'a str, String> {
    request
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("missing string field `{key}`"))
}

fn optional_str<'a>(request: &'a Value, key: &str) -> Result<Option<&'a str>, String> {
    match request.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value)),
        Some(_) => Err(format!("field `{key}` must be a string or null")),
    }
}

/// What the control loop should do after committing one request response.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ControlDirective {
    Continue,
    Shutdown,
    DetachForUpdate,
}

/// Handle one request line, returning its response line and the requested control transition.
pub async fn process_line(
    line: &str,
    host: &LocalHostHandle,
    preferences: &NotificationPreferencesHandle,
    window_focused: &AtomicBool,
) -> (Value, ControlDirective) {
    let request: Value = match serde_json::from_str(line) {
        Ok(value) => value,
        Err(error) => {
            return (
                error_response(Value::Null, format!("invalid JSON: {error}")),
                ControlDirective::Continue,
            );
        }
    };
    let id = request.get("id").cloned().unwrap_or(Value::Null);
    let Some(command) = request.get("command").and_then(Value::as_str) else {
        return (
            error_response(id, "missing string field `command`".to_owned()),
            ControlDirective::Continue,
        );
    };

    match command {
        "status" => {
            let result = json!({
                "has_active_turn": host.has_active_turn().await,
                "has_running_pty": host.has_running_pty().await,
                "runtime_is_shutdown": host.runtime_is_shutdown(),
                "window_focused": window_focused.load(Ordering::SeqCst),
            });
            (ok_response(id, result), ControlDirective::Continue)
        }
        "shutdown" => (ok_response(id, Value::Null), ControlDirective::Shutdown),
        "detach_for_update" => (
            ok_response(id, Value::Null),
            ControlDirective::DetachForUpdate,
        ),
        "log_webview" => {
            let result = (|| -> Result<Value, String> {
                let level = required_str(&request, "level")?;
                let message = required_str(&request, "message")?;
                let detail = optional_str(&request, "detail")?;
                commands::log_webview(level, message, detail);
                Ok(Value::Null)
            })();
            (respond(id, result), ControlDirective::Continue)
        }
        "open_in_external_editor" => {
            let result = (|| -> Result<Value, String> {
                let path = required_str(&request, "path")?;
                let editor = optional_str(&request, "editor")?;
                commands::launch_editor(path, editor)?;
                Ok(Value::Null)
            })();
            (respond(id, result), ControlDirective::Continue)
        }
        "reveal_in_file_manager" => {
            let result = (|| -> Result<Value, String> {
                let path = required_str(&request, "path")?;
                commands::launch_reveal(path)?;
                Ok(Value::Null)
            })();
            (respond(id, result), ControlDirective::Continue)
        }
        "open_external_url" => {
            let result = (|| -> Result<Value, String> {
                let url = required_str(&request, "url")?;
                commands::launch_external_url(url)?;
                Ok(Value::Null)
            })();
            (respond(id, result), ControlDirective::Continue)
        }
        "get_desktop_preferences" => {
            let result = serde_json::to_value(preferences.get())
                .map_err(|error| format!("serialize notification preferences: {error}"));
            (respond(id, result), ControlDirective::Continue)
        }
        "set_desktop_preferences" => {
            let result = (|| -> Result<Value, String> {
                let raw = request
                    .get("preferences")
                    .ok_or_else(|| "missing field `preferences`".to_owned())?;
                let next: NotificationPreferences = serde_json::from_value(raw.clone())
                    .map_err(|error| format!("invalid notification preferences: {error}"))?;
                let saved = preferences.set(next)?;
                serde_json::to_value(saved)
                    .map_err(|error| format!("serialize notification preferences: {error}"))
            })();
            (respond(id, result), ControlDirective::Continue)
        }
        "set_window_focused" => {
            let result = (|| -> Result<Value, String> {
                let focused = request
                    .get("focused")
                    .and_then(Value::as_bool)
                    .ok_or_else(|| "missing boolean field `focused`".to_owned())?;
                window_focused.store(focused, Ordering::SeqCst);
                Ok(Value::Null)
            })();
            (respond(id, result), ControlDirective::Continue)
        }
        "register_browser_bridge" => {
            let result = (|| -> Result<Value, String> {
                let url = required_str(&request, "url")?;
                let token = required_str(&request, "token")?;
                host.browser_bridge()
                    .set_endpoint(url.to_owned(), token.to_owned());
                Ok(Value::Null)
            })();
            (respond(id, result), ControlDirective::Continue)
        }
        other => (
            error_response(id, format!("unknown command `{other}`")),
            ControlDirective::Continue,
        ),
    }
}

struct DetachedEndpoint {
    listener: tokio::net::TcpListener,
    port: u16,
    attach_token: String,
    manifest_path: PathBuf,
}

impl DetachedEndpoint {
    async fn create(host: &LocalHostHandle) -> Result<Self, String> {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .map_err(|error| format!("bind desktop control listener: {error}"))?;
        let port = listener
            .local_addr()
            .map_err(|error| format!("read desktop control listener address: {error}"))?
            .port();
        let attach_token = braid_core::auth::TokenService::generate_token();
        let manifest_path = attach_info_path(host.data_dir());
        write_attach_info(
            &manifest_path,
            &AttachInfo {
                version: ATTACH_INFO_VERSION,
                pid: std::process::id(),
                port,
                attach_token: attach_token.clone(),
            },
        )
        .map_err(|error| {
            format!(
                "write desktop control record {}: {error}",
                manifest_path.display()
            )
        })?;
        Ok(Self {
            listener,
            port,
            attach_token,
            manifest_path,
        })
    }

    fn rewrite_manifest(&self) -> Result<(), String> {
        write_attach_info(
            &self.manifest_path,
            &AttachInfo {
                version: ATTACH_INFO_VERSION,
                pid: std::process::id(),
                port: self.port,
                attach_token: self.attach_token.clone(),
            },
        )
        .map_err(|error| {
            format!(
                "write desktop control record {}: {error}",
                self.manifest_path.display()
            )
        })
    }
}

async fn ensure_detached(
    detached: &mut Option<DetachedEndpoint>,
    host: &LocalHostHandle,
) -> Result<(), String> {
    if let Some(existing) = detached.as_ref() {
        return existing.rewrite_manifest();
    }
    *detached = Some(DetachedEndpoint::create(host).await?);
    Ok(())
}

/// Serve requests until stdin closes, a shutdown command arrives or the process is signalled.
///
/// Stdin is read on a dedicated thread so a blocked read never keeps the async runtime from
/// shutting down; the channel closes on EOF, which requests a graceful shutdown unless the shell
/// detached the host for an application update.
pub async fn serve(
    host: &LocalHostHandle,
    preferences: &NotificationPreferencesHandle,
    window_focused: &AtomicBool,
    output: &Output,
) -> Result<(), String> {
    let manifest_path = attach_info_path(host.data_dir());
    let (line_tx, mut line_rx) = tokio::sync::mpsc::unbounded_channel::<io::Result<String>>();
    std::thread::Builder::new()
        .name("braid-control-stdin".to_owned())
        .spawn(move || {
            let stdin = io::stdin();
            for line in stdin.lock().lines() {
                let failed = line.is_err();
                if line_tx.send(line).is_err() || failed {
                    break;
                }
            }
        })
        .map_err(|error| format!("spawn control stdin reader: {error}"))?;

    let mut detached: Option<DetachedEndpoint> = None;
    let mut signal = Box::pin(shutdown_signal());
    loop {
        let next = tokio::select! {
            line = line_rx.recv() => Some(line),
            _ = &mut signal => {
                if let Some(endpoint) = detached.as_ref() {
                    remove_attach_info(&endpoint.manifest_path);
                }
                return Ok(());
            }
        };
        let line = match next {
            Some(Some(Ok(line))) => line,
            Some(Some(Err(error))) => {
                let response = error_response(Value::Null, format!("read control stdin: {error}"));
                let _ = output.write_value(&response);
                break;
            }
            Some(None) | None => break,
        };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let (response, directive) = process_line(line, host, preferences, window_focused).await;
        match directive {
            ControlDirective::Continue => {
                output
                    .write_value(&response)
                    .map_err(|error| format!("write control response: {error}"))?;
            }
            ControlDirective::Shutdown => {
                output
                    .write_value(&response)
                    .map_err(|error| format!("write control response: {error}"))?;
                if let Some(endpoint) = detached.as_ref() {
                    remove_attach_info(&endpoint.manifest_path);
                }
                return Ok(());
            }
            ControlDirective::DetachForUpdate => match ensure_detached(&mut detached, host).await {
                Ok(()) => {
                    output
                        .write_value(&response)
                        .map_err(|error| format!("write control response: {error}"))?;
                }
                Err(error) => {
                    let failed = error_response(
                        response_id(&response),
                        format!("prepare desktop host detach: {error}"),
                    );
                    output
                        .write_value(&failed)
                        .map_err(|error| format!("write control response: {error}"))?;
                }
            },
        }
    }

    let Some(endpoint) = detached else {
        return Ok(());
    };
    output.clear_stream();
    let result = serve_detached(endpoint, host, preferences, window_focused, output).await;
    remove_attach_info(&manifest_path);
    result
}

/// Accept the next desktop attach handshake and serve that client until it exits or detaches.
async fn serve_detached(
    endpoint: DetachedEndpoint,
    host: &LocalHostHandle,
    preferences: &NotificationPreferencesHandle,
    window_focused: &AtomicBool,
    output: &Output,
) -> Result<(), String> {
    let mut signal = Box::pin(shutdown_signal());
    loop {
        let (stream, _) = tokio::select! {
            accepted = endpoint.listener.accept() => {
                accepted.map_err(|error| format!("accept desktop control connection: {error}"))?
            }
            _ = &mut signal => return Ok(()),
        };
        let _ = stream.set_nodelay(true);
        let std_stream = match stream.into_std() {
            Ok(stream) => stream,
            Err(error) => {
                tracing::warn!(%error, "converting desktop control stream failed");
                continue;
            }
        };
        if let Err(error) = std_stream.set_nonblocking(false) {
            tracing::warn!(%error, "setting desktop control stream blocking failed");
            continue;
        }
        let reader_stream = match std_stream.try_clone() {
            Ok(stream) => stream,
            Err(error) => {
                tracing::warn!(%error, "cloning desktop control reader failed");
                continue;
            }
        };
        let (line_tx, mut line_rx) = tokio::sync::mpsc::unbounded_channel::<io::Result<String>>();
        if let Err(error) = std::thread::Builder::new()
            .name("braid-control-client".to_owned())
            .spawn(move || {
                let reader = BufReader::new(reader_stream);
                for line in reader.lines() {
                    let failed = line.is_err();
                    if line_tx.send(line).is_err() || failed {
                        break;
                    }
                }
            })
        {
            tracing::warn!(%error, "spawning desktop control reader failed");
            continue;
        }
        let first = tokio::select! {
            line = line_rx.recv() => line,
            _ = tokio::time::sleep(ATTACH_HANDSHAKE_TIMEOUT) => {
                tracing::warn!("desktop control attach handshake timed out");
                let _ = std_stream.shutdown(std::net::Shutdown::Both);
                continue;
            }
            _ = &mut signal => return Ok(()),
        };
        let Some(Ok(first_line)) = first else {
            continue;
        };
        let first_line = first_line.trim();
        let first: Value = match serde_json::from_str(first_line) {
            Ok(value) => value,
            Err(error) => {
                let mut writer = &std_stream;
                let _ = write_line(
                    &mut writer,
                    &error_response(Value::Null, format!("invalid attach request: {error}")),
                );
                let _ = std_stream.shutdown(std::net::Shutdown::Both);
                continue;
            }
        };
        let id = first.get("id").cloned().unwrap_or(Value::Null);
        let attach_ok = first.get("command").and_then(Value::as_str) == Some("attach")
            && first.get("attach_token").and_then(Value::as_str)
                == Some(endpoint.attach_token.as_str());
        if !attach_ok {
            let mut writer = &std_stream;
            let _ = write_line(
                &mut writer,
                &error_response(id, "attach token rejected".to_owned()),
            );
            let _ = std_stream.shutdown(std::net::Shutdown::Both);
            continue;
        }

        remove_attach_info(&endpoint.manifest_path);
        output.set_stream(std_stream);
        let ready = ok_response(id.clone(), ready_message(host, preferences.get()));
        if output.write_value(&ready).is_err() {
            output.clear_stream();
            remove_attach_info(&endpoint.manifest_path);
            return Ok(());
        }

        let mut rearm_detach = false;
        let mut shutdown = false;
        loop {
            tokio::select! {
                line = line_rx.recv() => {
                    let line = match line {
                        Some(Ok(line)) => line,
                        Some(Err(error)) => {
                            let _ = output.write_value(&error_response(
                                Value::Null,
                                format!("read control client: {error}"),
                            ));
                            break;
                        }
                        None => break,
                    };
                    let line = line.trim();
                    if line.is_empty() {
                        continue;
                    }
                    let (response, directive) =
                        process_line(line, host, preferences, window_focused).await;
                    match directive {
                        ControlDirective::Continue => {
                            if output.write_value(&response).is_err() {
                                break;
                            }
                        }
                        ControlDirective::Shutdown => {
                            let _ = output.write_value(&response);
                            shutdown = true;
                            break;
                        }
                        ControlDirective::DetachForUpdate => match endpoint.rewrite_manifest() {
                            Ok(()) => {
                                rearm_detach = true;
                                if output.write_value(&response).is_err() {
                                    break;
                                }
                            }
                            Err(error) => {
                                let failed = error_response(
                                    response_id(&response),
                                    format!("prepare desktop host detach: {error}"),
                                );
                                if output.write_value(&failed).is_err() {
                                    break;
                                }
                            }
                        },
                    }
                }
                _ = &mut signal => {
                    shutdown = true;
                    break;
                }
            }
        }
        output.clear_stream();
        if shutdown || !rearm_detach {
            return Ok(());
        }
        // The desktop process quit for an update: keep the host alive for the next client.
    }
}

#[cfg(unix)]
async fn shutdown_signal() {
    use tokio::signal::unix::{SignalKind, signal};
    let interrupt = signal(SignalKind::interrupt());
    let terminate = signal(SignalKind::terminate());
    let (Ok(mut interrupt), Ok(mut terminate)) = (interrupt, terminate) else {
        std::future::pending::<()>().await;
        return;
    };
    tokio::select! {
        _ = interrupt.recv() => {}
        _ = terminate.recv() => {}
    }
}

#[cfg(not(unix))]
async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ready_message_carries_handshake_parts() {
        let endpoint = crate::LocalHostEndpoint {
            host_id: "host-1".to_owned(),
            ws_url: "ws://127.0.0.1:1/ws/rpc".to_owned(),
            http_url: "http://127.0.0.1:1".to_owned(),
            session_token: "a".repeat(64),
            proxy_url: "http://127.0.0.1:2".to_owned(),
        };
        let value = serde_json::to_value(&endpoint).expect("endpoint json");
        assert_eq!(value["host_id"], json!("host-1"));
        assert_eq!(value["proxy_url"], json!("http://127.0.0.1:2"));
        assert!(value.get("hostId").is_none());
    }

    #[test]
    fn notification_event_wraps_payload() {
        let wire = NotificationDraftWire {
            title: "Turn failed".to_owned(),
            body: "braid — provider_timeout".to_owned(),
            sound: Some("Glass".to_owned()),
        };
        assert_eq!(
            notification_event(&wire),
            json!({
                "type": "event",
                "event": "notification",
                "payload": {
                    "title": "Turn failed",
                    "body": "braid — provider_timeout",
                    "sound": "Glass",
                },
            })
        );
    }

    #[test]
    fn notifications_module_is_reachable() {
        let _ = crate::notifications::NotificationPreferences::default();
    }

    #[test]
    fn attach_record_round_trips_and_stays_owner_only() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = attach_info_path(dir.path());
        let info = AttachInfo {
            version: ATTACH_INFO_VERSION,
            pid: 42,
            port: 12345,
            attach_token: "b".repeat(64),
        };
        write_attach_info(&path, &info).expect("write attach record");
        let raw = fs::read_to_string(&path).expect("read attach record");
        let parsed: AttachInfo = serde_json::from_str(&raw).expect("parse attach record");
        assert_eq!(parsed.version, 1);
        assert_eq!(parsed.port, 12345);
        assert_eq!(parsed.attach_token, "b".repeat(64));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).expect("metadata").permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "attach record must be owner-only");
        }
        remove_attach_info(&path);
        assert!(!path.exists());
    }
}
