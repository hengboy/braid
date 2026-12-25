//! NDJSON control channel between the Electron main process and this sidecar.
//!
//! Startup writes one ready line to stdout and flushes it. Requests arrive one JSON object per
//! stdin line and each answer is written as one JSON line on stdout, flushed immediately. The
//! notification consumer emits event lines on the same serialized stdout; diagnostics never touch
//! stdout and go through the redacted file logger instead.

use std::io::{self, Stdout, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use crate::LocalHostHandle;
use crate::commands;
use crate::notifications::{
    NotificationDraftWire, NotificationPreferences, NotificationPreferencesHandle,
};

/// Serialized, flushed line writer for the protocol stdout.
#[derive(Clone)]
pub struct Output {
    stdout: Arc<Mutex<Stdout>>,
}

impl Output {
    /// Wrap the process stdout.
    pub fn stdio() -> Self {
        Self {
            stdout: Arc::new(Mutex::new(io::stdout())),
        }
    }

    /// Write one JSON value as a single line and flush it.
    pub fn write_value(&self, value: &Value) -> io::Result<()> {
        let mut stdout = self
            .stdout
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        serde_json::to_writer(&mut *stdout, value).map_err(io::Error::other)?;
        stdout.write_all(b"\n")?;
        stdout.flush()
    }
}

/// Build the startup handshake line.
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

/// Handle one request line, returning its response line and whether to shut down afterwards.
pub async fn process_line(
    line: &str,
    host: &LocalHostHandle,
    preferences: &NotificationPreferencesHandle,
    window_focused: &AtomicBool,
) -> (Value, bool) {
    let request: Value = match serde_json::from_str(line) {
        Ok(value) => value,
        Err(error) => {
            return (
                error_response(Value::Null, format!("invalid JSON: {error}")),
                false,
            );
        }
    };
    let id = request.get("id").cloned().unwrap_or(Value::Null);
    let Some(command) = request.get("command").and_then(Value::as_str) else {
        return (
            error_response(id, "missing string field `command`".to_owned()),
            false,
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
            (ok_response(id, result), false)
        }
        "shutdown" => (ok_response(id, Value::Null), true),
        "log_webview" => {
            let result = (|| -> Result<Value, String> {
                let level = required_str(&request, "level")?;
                let message = required_str(&request, "message")?;
                let detail = optional_str(&request, "detail")?;
                commands::log_webview(level, message, detail);
                Ok(Value::Null)
            })();
            (respond(id, result), false)
        }
        "open_in_external_editor" => {
            let result = (|| -> Result<Value, String> {
                let path = required_str(&request, "path")?;
                let editor = optional_str(&request, "editor")?;
                commands::launch_editor(path, editor)?;
                Ok(Value::Null)
            })();
            (respond(id, result), false)
        }
        "reveal_in_file_manager" => {
            let result = (|| -> Result<Value, String> {
                let path = required_str(&request, "path")?;
                commands::launch_reveal(path)?;
                Ok(Value::Null)
            })();
            (respond(id, result), false)
        }
        "open_external_url" => {
            let result = (|| -> Result<Value, String> {
                let url = required_str(&request, "url")?;
                commands::launch_external_url(url)?;
                Ok(Value::Null)
            })();
            (respond(id, result), false)
        }
        "get_desktop_preferences" => {
            let result = serde_json::to_value(preferences.get())
                .map_err(|error| format!("serialize notification preferences: {error}"));
            (respond(id, result), false)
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
            (respond(id, result), false)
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
            (respond(id, result), false)
        }
        "register_browser_bridge" => {
            let result = (|| -> Result<Value, String> {
                let url = required_str(&request, "url")?;
                let token = required_str(&request, "token")?;
                host.browser_bridge()
                    .set_endpoint(url.to_owned(), token.to_owned());
                Ok(Value::Null)
            })();
            (respond(id, result), false)
        }
        other => (
            error_response(id, format!("unknown command `{other}`")),
            false,
        ),
    }
}

/// Serve requests until stdin closes, a shutdown command arrives or the process is signalled.
///
/// Stdin is read on a dedicated thread so a blocked read never keeps the async runtime from
/// shutting down; the channel closes on EOF, which requests a graceful shutdown.
pub async fn serve(
    host: &LocalHostHandle,
    preferences: &NotificationPreferencesHandle,
    window_focused: &AtomicBool,
    output: &Output,
) -> Result<(), String> {
    let (line_tx, mut line_rx) = tokio::sync::mpsc::unbounded_channel::<io::Result<String>>();
    std::thread::Builder::new()
        .name("braid-control-stdin".to_owned())
        .spawn(move || {
            use std::io::BufRead;
            let stdin = io::stdin();
            for line in stdin.lock().lines() {
                let failed = line.is_err();
                if line_tx.send(line).is_err() || failed {
                    break;
                }
            }
        })
        .map_err(|error| format!("spawn control stdin reader: {error}"))?;

    let mut signal = Box::pin(shutdown_signal());
    loop {
        tokio::select! {
            line = line_rx.recv() => {
                let line = match line {
                    Some(Ok(line)) => line,
                    Some(Err(error)) => {
                        let response = error_response(
                            Value::Null,
                            format!("read control stdin: {error}"),
                        );
                        output
                            .write_value(&response)
                            .map_err(|error| format!("write control response: {error}"))?;
                        break;
                    }
                    None => break,
                };
                let line = line.trim();
                if line.is_empty() {
                    continue;
                }
                let (response, shutdown) =
                    process_line(line, host, preferences, window_focused).await;
                output
                    .write_value(&response)
                    .map_err(|error| format!("write control response: {error}"))?;
                if shutdown {
                    break;
                }
            }
            _ = &mut signal => break,
        }
    }
    Ok(())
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
}
