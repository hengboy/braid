//! End-to-end checks for the sidecar NDJSON control channel.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use braid_desktop_host::control::notification_event;
use braid_desktop_host::notifications::NotificationDraftWire;
use serde_json::{Value, json};

const READY_TIMEOUT: Duration = Duration::from_secs(45);
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(15);
const EXIT_TIMEOUT: Duration = Duration::from_secs(20);

struct Sidecar {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    stderr: Arc<Mutex<String>>,
}

impl Sidecar {
    fn spawn(home: &Path) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_braid-desktop-host"));
        command
            .env("HOME", home)
            .env("USERPROFILE", home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        command.env("SHELL", "/usr/bin/false");
        let mut child = command.spawn().expect("spawn braid-desktop-host");
        let stdin = child.stdin.take().expect("piped stdin");
        let stdout = child.stdout.take().expect("piped stdout");
        let stderr = child.stderr.take().expect("piped stderr");

        let (line_tx, lines) = mpsc::channel();
        std::thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines() {
                match line {
                    Ok(line) => {
                        if line_tx.send(line).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        });

        let stderr_buffer = Arc::new(Mutex::new(String::new()));
        let stderr_sink = Arc::clone(&stderr_buffer);
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stderr);
            let mut text = String::new();
            let _ = reader.read_to_string(&mut text);
            if let Ok(mut sink) = stderr_sink.lock() {
                sink.push_str(&text);
            }
        });

        Self {
            child,
            stdin: Some(stdin),
            lines,
            stderr: stderr_buffer,
        }
    }

    fn stderr_text(&self) -> String {
        self.stderr
            .lock()
            .map(|text| text.clone())
            .unwrap_or_default()
    }

    fn next_line_within(&self, timeout: Duration) -> String {
        self.lines.recv_timeout(timeout).unwrap_or_else(|error| {
            panic!(
                "no sidecar stdout line within {timeout:?}: {error}; stderr: {}",
                self.stderr_text()
            )
        })
    }

    fn next_line(&self) -> String {
        self.next_line_within(RESPONSE_TIMEOUT)
    }

    fn wait_ready(&self) -> Value {
        let line = self.next_line_within(READY_TIMEOUT);
        let value: Value = serde_json::from_str(&line)
            .unwrap_or_else(|error| panic!("startup stdout must be JSON: {line:?}: {error}"));
        assert_eq!(
            value["type"],
            json!("ready"),
            "first protocol line must be the ready handshake, got {value}"
        );
        value
    }

    fn send_raw(&mut self, raw: &str) {
        let stdin = self.stdin.as_mut().expect("sidecar stdin open");
        stdin
            .write_all(raw.as_bytes())
            .expect("write control request");
        stdin.write_all(b"\n").expect("terminate request line");
        stdin.flush().expect("flush control request");
    }

    fn request(&mut self, request: &Value) -> Value {
        let id = request["id"].clone();
        self.send_raw(&request.to_string());
        loop {
            let line = self.next_line();
            let response: Value = serde_json::from_str(&line)
                .unwrap_or_else(|error| panic!("stdout line must be JSON: {line:?}: {error}"));
            if response.get("type") == Some(&json!("event")) {
                continue;
            }
            assert_eq!(
                response["id"], id,
                "response id must echo the request: {response}"
            );
            return response;
        }
    }

    fn wait_exit(&mut self) -> std::process::ExitStatus {
        let deadline = Instant::now() + EXIT_TIMEOUT;
        loop {
            match self.child.try_wait().expect("poll sidecar exit") {
                Some(status) => return status,
                None if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                None => {
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                    panic!(
                        "sidecar did not exit within {EXIT_TIMEOUT:?}; stderr: {}",
                        self.stderr_text()
                    );
                }
            }
        }
    }
}

impl Drop for Sidecar {
    fn drop(&mut self) {
        if let Ok(None) = self.child.try_wait() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn collect_files(root: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_files(&path, out);
        } else {
            out.push(path);
        }
    }
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty()
        && haystack
            .windows(needle.len())
            .any(|window| window == needle)
}

#[test]
fn sidecar_serves_control_channel_without_leaking_the_session_token() {
    let home = tempfile::tempdir().expect("isolated home");
    let mut sidecar = Sidecar::spawn(home.path());
    let ready = sidecar.wait_ready();

    let endpoint = &ready["endpoint"];
    let token = endpoint["session_token"]
        .as_str()
        .expect("ready endpoint carries a session token");
    assert_eq!(token.len(), 64, "session token must be 256 bits of hex");
    assert!(
        token
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
        "session token must be lowercase hex: {token}"
    );
    for field in [
        "host_id",
        "ws_url",
        "http_url",
        "session_token",
        "proxy_url",
    ] {
        assert!(
            endpoint.get(field).is_some_and(Value::is_string),
            "ready endpoint must carry string field `{field}`: {endpoint}"
        );
    }
    assert!(
        endpoint["ws_url"]
            .as_str()
            .is_some_and(|url| url.starts_with("ws://127.0.0.1:"))
    );
    assert!(
        endpoint["http_url"]
            .as_str()
            .is_some_and(|url| url.starts_with("http://127.0.0.1:"))
    );
    assert!(
        endpoint["proxy_url"]
            .as_str()
            .is_some_and(|url| url.starts_with("http://127.0.0.1:"))
    );
    assert_eq!(ready["descriptor"]["host_id"], endpoint["host_id"]);
    assert_eq!(ready["descriptor"]["kind"], json!("local_embedded"));
    assert_eq!(
        ready["desktop_environment"]["os"],
        json!(std::env::consts::OS)
    );
    assert_eq!(
        ready["desktop_environment"]["arch"],
        json!(std::env::consts::ARCH)
    );
    assert!(
        ready["desktop_environment"]["apple_silicon"]
            .as_bool()
            .is_some(),
        "desktop_environment must carry a boolean apple_silicon"
    );
    assert_eq!(
        ready["desktop_preferences"],
        json!({"banners": true, "sound": true, "quietFocused": false})
    );

    // The token travels only through the pipe: never in argv and never on disk.
    #[cfg(unix)]
    {
        let args = Command::new("ps")
            .args(["-p", &sidecar.child.id().to_string(), "-o", "args="])
            .output()
            .expect("inspect sidecar argv with ps");
        let argv = String::from_utf8_lossy(&args.stdout);
        assert!(
            !argv.contains(token),
            "the session token must not appear in argv: {argv}"
        );
    }
    let mut files = Vec::new();
    collect_files(home.path(), &mut files);
    assert!(
        !files.is_empty(),
        "host startup must write its data under the isolated home"
    );
    for file in &files {
        let bytes = fs::read(file).unwrap_or_default();
        assert!(
            !contains_bytes(&bytes, token.as_bytes()),
            "the session token leaked into {}",
            file.display()
        );
        assert!(
            !file.to_string_lossy().contains(token),
            "the session token leaked into the path {}",
            file.display()
        );
    }

    let status = sidecar.request(&json!({"id": 1, "command": "status"}));
    assert_eq!(status["ok"], json!(true), "status must succeed: {status}");
    assert_eq!(
        status["result"],
        json!({
            "has_active_turn": false,
            "has_running_pty": false,
            "runtime_is_shutdown": false,
            "window_focused": false,
        })
    );

    let logged = sidecar.request(&json!({
        "id": 2,
        "command": "log_webview",
        "level": "error",
        "message": "renderer exploded",
        "detail": "stack trace",
    }));
    assert_eq!(logged, json!({"id": 2, "ok": true, "result": null}));

    let focused = sidecar.request(&json!({
        "id": 3,
        "command": "set_window_focused",
        "focused": true,
    }));
    assert_eq!(focused, json!({"id": 3, "ok": true, "result": null}));
    let status = sidecar.request(&json!({"id": 4, "command": "status"}));
    assert_eq!(status["result"]["window_focused"], json!(true));

    let prefs = sidecar.request(&json!({"id": 5, "command": "get_desktop_preferences"}));
    assert_eq!(
        prefs,
        json!({
            "id": 5,
            "ok": true,
            "result": {"banners": true, "sound": true, "quietFocused": false},
        })
    );

    let updated = sidecar.request(&json!({
        "id": 6,
        "command": "set_desktop_preferences",
        "preferences": {"banners": false, "sound": true, "quietFocused": true},
    }));
    assert_eq!(
        updated,
        json!({
            "id": 6,
            "ok": true,
            "result": {"banners": false, "sound": true, "quietFocused": true},
        })
    );
    let prefs_path = home.path().join(".braid").join("desktop-preferences.json");
    let raw = fs::read_to_string(&prefs_path).expect("desktop-preferences.json written");
    let on_disk: Value = serde_json::from_str(&raw).expect("preferences file is JSON");
    assert_eq!(
        on_disk,
        json!({"banners": false, "sound": true, "quietFocused": true})
    );
    assert!(
        !raw.contains("quiet_focused"),
        "the file must use camelCase fields: {raw}"
    );
    assert!(
        !home
            .path()
            .join(".braid")
            .join("desktop-preferences.json.tmp")
            .exists(),
        "the atomic temp file must be renamed away"
    );

    let invalid = sidecar.request(&json!({
        "id": 7,
        "command": "set_desktop_preferences",
        "preferences": {"banners": "yes"},
    }));
    assert_eq!(invalid["ok"], json!(false));
    assert!(invalid["error"].as_str().is_some_and(|e| !e.is_empty()));
    let unchanged = sidecar.request(&json!({"id": 8, "command": "get_desktop_preferences"}));
    assert_eq!(
        unchanged["result"],
        json!({"banners": false, "sound": true, "quietFocused": true}),
        "a rejected update must leave the stored preferences unchanged"
    );

    let unknown = sidecar.request(&json!({"id": 9, "command": "explode"}));
    assert_eq!(unknown["ok"], json!(false));
    assert!(
        unknown["error"]
            .as_str()
            .is_some_and(|error| error.contains("unknown command")),
        "unknown command must report an error: {unknown}"
    );

    sidecar.send_raw("{not valid json");
    let malformed_line = sidecar.next_line();
    let malformed: Value =
        serde_json::from_str(&malformed_line).expect("malformed request still answers JSON");
    assert_eq!(malformed["ok"], json!(false));
    assert!(malformed["error"].as_str().is_some());

    let bad_editor = sidecar.request(&json!({
        "id": 10,
        "command": "open_in_external_editor",
        "path": "-flag",
    }));
    assert_eq!(bad_editor["ok"], json!(false));
    assert!(bad_editor["error"].as_str().is_some_and(|e| !e.is_empty()));
    let bad_reveal = sidecar.request(&json!({
        "id": 11,
        "command": "reveal_in_file_manager",
        "path": "relative/note.txt",
    }));
    assert_eq!(bad_reveal["ok"], json!(false));
    let bad_url = sidecar.request(&json!({
        "id": 12,
        "command": "open_external_url",
        "url": "ftp://example.com",
    }));
    assert_eq!(bad_url["ok"], json!(false));

    let shutdown = sidecar.request(&json!({"id": 13, "command": "shutdown"}));
    assert_eq!(shutdown, json!({"id": 13, "ok": true, "result": null}));
    let status = sidecar.wait_exit();
    assert_eq!(status.code(), Some(0), "shutdown must exit cleanly");
}

#[test]
fn sidecar_exits_gracefully_on_stdin_eof() {
    let home = tempfile::tempdir().expect("isolated home");
    let mut sidecar = Sidecar::spawn(home.path());
    let ready = sidecar.wait_ready();
    assert_eq!(ready["type"], json!("ready"));

    let status = sidecar.request(&json!({"id": 1, "command": "status"}));
    assert_eq!(status["ok"], json!(true));

    drop(sidecar.stdin.take().expect("sidecar stdin open"));
    let exit = sidecar.wait_exit();
    assert_eq!(
        exit.code(),
        Some(0),
        "stdin EOF must trigger a graceful shutdown and exit 0"
    );
}

#[cfg(unix)]
#[test]
fn sidecar_exits_gracefully_on_sigterm() {
    let home = tempfile::tempdir().expect("isolated home");
    let mut sidecar = Sidecar::spawn(home.path());
    let ready = sidecar.wait_ready();
    assert_eq!(ready["type"], json!("ready"));

    let signal = Command::new("kill")
        .args(["-TERM", &sidecar.child.id().to_string()])
        .status()
        .expect("send SIGTERM to sidecar");
    assert!(signal.success(), "SIGTERM must reach the sidecar");

    let exit = sidecar.wait_exit();
    assert_eq!(
        exit.code(),
        Some(0),
        "SIGTERM must trigger a graceful shutdown and exit 0"
    );
}

#[test]
fn notification_wire_shape_matches_control_protocol() {
    let wire = NotificationDraftWire {
        title: "Turn failed".to_owned(),
        body: "braid · Hooks audit — provider_timeout".to_owned(),
        sound: Some("Glass".to_owned()),
    };
    assert_eq!(
        notification_event(&wire),
        json!({
            "type": "event",
            "event": "notification",
            "payload": {
                "title": "Turn failed",
                "body": "braid · Hooks audit — provider_timeout",
                "sound": "Glass",
            },
        })
    );
    let silent = NotificationDraftWire {
        title: "Turn completed".to_owned(),
        body: "Open Braid to review the turn".to_owned(),
        sound: None,
    };
    let value = notification_event(&silent);
    assert_eq!(
        value["payload"],
        json!({
            "title": "Turn completed",
            "body": "Open Braid to review the turn",
            "sound": null,
        })
    );
}
