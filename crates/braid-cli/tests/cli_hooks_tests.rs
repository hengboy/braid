//! CLI behavior for `braid hooks events`, `list`, `check`, `reload`, `test` and `log`.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use braid_core::runtime::hooks::EVENT_CATALOG;

fn run(home: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_braid"))
        .env("HOME", home)
        .args(args)
        .output()
        .expect("run braid")
}

fn text(output: &std::process::Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn write_hooks(home: &Path, contents: &str) -> PathBuf {
    let data_dir = home.join(".braid");
    std::fs::create_dir_all(&data_dir).expect("create data dir");
    std::fs::write(data_dir.join("hooks.toml"), contents).expect("write hooks.toml");
    data_dir
}

/// Serve one request with a fixed response and return it to the test.
fn spawn_once_server(
    status_line: &'static str,
    body: &'static str,
) -> (String, std::thread::JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind test server");
    listener
        .set_nonblocking(true)
        .expect("nonblocking listener");
    let addr = listener.local_addr().expect("test server address");
    let handle = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(10);
        let stream = loop {
            match listener.accept() {
                Ok((stream, _)) => break Some(stream),
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    if Instant::now() >= deadline {
                        break None;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break None,
            }
        };
        let Some(mut stream) = stream else {
            return String::new();
        };
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("read timeout");
        let mut received = Vec::new();
        let mut buffer = [0_u8; 4096];
        while !received.windows(4).any(|window| window == b"\r\n\r\n") {
            match stream.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(read) => received.extend_from_slice(&buffer[..read]),
            }
        }
        let request = String::from_utf8_lossy(&received).into_owned();
        let response = format!(
            "{status_line}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\
             connection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(response.as_bytes());
        let _ = stream.flush();
        request
    });
    (format!("http://{addr}"), handle)
}

#[test]
fn hooks_check_validates_documents_offline() {
    let home = tempfile::tempdir().expect("temp HOME");
    write_hooks(
        home.path(),
        r#"
[[hooks]]
id = "notify-approval"
event = "approval.waiting"
command = "/usr/bin/true"

[[hooks]]
id = "turn-filter"
event = "turn.*"
command = "/usr/bin/true"
when = { outcome = "completed" }
"#,
    );
    let ok = run(home.path(), &["hooks", "check"]);
    assert!(ok.status.success(), "{}", text(&ok));
    assert!(
        String::from_utf8_lossy(&ok.stdout).contains("ok: 2 hook(s)"),
        "{}",
        text(&ok)
    );

    let custom = tempfile::tempdir().expect("custom temp dir");
    let custom_file = custom.path().join("candidate.toml");
    std::fs::write(
        &custom_file,
        "[[hooks]]\nid = \"one\"\nevent = \"thread.started\"\ncommand = \"/usr/bin/true\"\n",
    )
    .expect("write candidate");
    let file_arg = custom_file.to_string_lossy().into_owned();
    let explicit = run(home.path(), &["hooks", "check", "--file", &file_arg]);
    assert!(explicit.status.success(), "{}", text(&explicit));
    assert!(
        String::from_utf8_lossy(&explicit.stdout).contains("ok: 1 hook(s)"),
        "{}",
        text(&explicit)
    );

    let missing_home = tempfile::tempdir().expect("missing temp HOME");
    let missing = run(missing_home.path(), &["hooks", "check"]);
    assert!(missing.status.success(), "{}", text(&missing));
    assert!(
        String::from_utf8_lossy(&missing.stdout).contains("no hooks configured"),
        "{}",
        text(&missing)
    );
    let missing_explicit = run(
        missing_home.path(),
        &["hooks", "check", "--file", "/definitely/missing/hooks.toml"],
    );
    assert!(
        !missing_explicit.status.success(),
        "explicit missing --file must fail: {}",
        text(&missing_explicit)
    );

    for (name, doc, expected) in [
        (
            "unknown event",
            "[[hooks]]\nid = \"bad\"\nevent = \"turn.finish\"\ncommand = \"/usr/bin/true\"\n",
            "unknown hook event `turn.finish`",
        ),
        (
            "duplicate id",
            "[[hooks]]\nid = \"same\"\nevent = \"turn.ended\"\ncommand = \"/usr/bin/true\"\n\n\
             [[hooks]]\nid = \"same\"\nevent = \"turn.started\"\ncommand = \"/usr/bin/true\"\n",
            "declared more than once",
        ),
        (
            "unknown when key",
            "[[hooks]]\nid = \"bad\"\nevent = \"turn.ended\"\ncommand = \"/usr/bin/true\"\n\
             when = { nope = \"x\" }\n",
            "when",
        ),
        (
            "relative cwd",
            "[[hooks]]\nid = \"bad\"\nevent = \"turn.ended\"\ncommand = \"/usr/bin/true\"\n\
             cwd = \"relative/path\"\n",
            "must be `host`, `thread` or an absolute path",
        ),
    ] {
        write_hooks(home.path(), doc);
        let invalid = run(home.path(), &["hooks", "check"]);
        assert!(
            !invalid.status.success(),
            "{name} must fail: {}",
            text(&invalid)
        );
        let output = text(&invalid);
        assert!(
            output.contains(expected),
            "{name} must explain `{expected}`: {output}"
        );
    }
}

#[test]
fn hooks_reload_posts_to_the_running_host_and_reports_errors() {
    let home = tempfile::tempdir().expect("temp HOME");
    let (url, server) = spawn_once_server(
        "HTTP/1.1 200 OK",
        r#"{"editable":true,"hooks":[{"id":"a"},{"id":"b"}]}"#,
    );
    let output = run(
        home.path(),
        &["hooks", "reload", "--url", &url, "--token", "test-token"],
    );
    assert!(output.status.success(), "{}", text(&output));
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("reloaded 2 hook(s)"),
        "{}",
        text(&output)
    );
    let request = server.join().expect("server thread");
    assert!(
        request.starts_with("POST /api/hooks/reload HTTP/1.1"),
        "{request}"
    );
    assert!(
        request
            .to_ascii_lowercase()
            .contains("authorization: bearer test-token"),
        "{request}"
    );

    let (url, server) = spawn_once_server(
        "HTTP/1.1 400 Bad Request",
        r#"{"code":"validation_failed","message":"hooks file is not valid: unknown hook event","detail":null}"#,
    );
    let failed = run(
        home.path(),
        &["hooks", "reload", "--url", &url, "--token", "test-token"],
    );
    assert!(!failed.status.success(), "{}", text(&failed));
    assert!(
        text(&failed).contains("unknown hook event"),
        "{}",
        text(&failed)
    );
    let _ = server.join().expect("error server thread");
}

#[test]
fn hooks_reload_token_override_resolves_url_from_environment() {
    let home = tempfile::tempdir().expect("temp HOME");
    let (url, server) = spawn_once_server(
        "HTTP/1.1 200 OK",
        r#"{"editable":true,"hooks":[{"id":"a"}]}"#,
    );
    let output = Command::new(env!("CARGO_BIN_EXE_braid"))
        .env("HOME", home.path())
        .env("BRAID_HOST_URL", &url)
        .env_remove("BRAID_TOKEN")
        .args(["hooks", "reload", "--token", "override-token"])
        .output()
        .expect("run braid");
    assert!(output.status.success(), "{}", text(&output));
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("reloaded 1 hook(s)"),
        "{}",
        text(&output)
    );
    let request = server.join().expect("server thread");
    assert!(
        request.starts_with("POST /api/hooks/reload HTTP/1.1"),
        "{request}"
    );
    assert!(
        request
            .to_ascii_lowercase()
            .contains("authorization: bearer override-token"),
        "{request}"
    );
}

#[test]
fn hooks_events_lists_the_full_catalog() {
    let home = tempfile::tempdir().expect("temp HOME");
    let output = run(home.path(), &["hooks", "events"]);
    assert!(output.status.success(), "{}", text(&output));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("EVENT"), "{stdout}");
    assert!(stdout.contains("SOURCE"), "{stdout}");
    assert!(stdout.contains("DESCRIPTION"), "{stdout}");
    for entry in EVENT_CATALOG {
        assert!(
            stdout.contains(entry.kind.as_str()),
            "catalog output misses {}: {stdout}",
            entry.kind.as_str()
        );
        assert!(
            stdout.contains(entry.description),
            "catalog output misses description for {}: {stdout}",
            entry.kind.as_str()
        );
    }
    let rows = stdout
        .lines()
        .filter(|line| {
            EVENT_CATALOG
                .iter()
                .any(|entry| line.starts_with(entry.kind.as_str()))
        })
        .count();
    assert_eq!(rows, EVENT_CATALOG.len());
}

#[test]
fn hooks_list_shows_event_patterns_and_conditions() {
    let home = tempfile::tempdir().expect("temp HOME");
    write_hooks(
        home.path(),
        r#"
[[hooks]]
id = "approval-wild"
event = "approval.*"
command = "/usr/bin/true"
when = { status = "pending" }

[[hooks]]
id = "turn-filter"
event = "turn.*"
command = "/usr/bin/true"
filter = { outcome = "completed", provider = "codex" }

[[hooks]]
id = "plain"
event = "thread.started"
command = "/usr/bin/true"
"#,
    );
    let output = run(home.path(), &["hooks", "list"]);
    assert!(output.status.success(), "{}", text(&output));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("WHEN"), "{stdout}");
    assert!(stdout.contains("approval.*"), "{stdout}");
    assert!(stdout.contains("status=pending"), "{stdout}");
    assert!(stdout.contains("turn.*"), "{stdout}");
    assert!(
        stdout.contains("outcome=completed,provider=codex"),
        "{stdout}"
    );
    assert!(stdout.contains("plain"), "{stdout}");
}

#[test]
fn hooks_test_matches_patterns_and_explains_when_skips() {
    let home = tempfile::tempdir().expect("temp HOME");
    write_hooks(
        home.path(),
        r#"
[[hooks]]
id = "approval-wild"
event = "approval.*"
command = "/usr/bin/true"
when = { status = "pending" }

[[hooks]]
id = "approval-approved"
event = "approval.*"
command = "/usr/bin/true"
when = { status = "approved" }

[[hooks]]
id = "turn-filter"
event = "turn.*"
command = "/usr/bin/true"
filter = { outcome = "completed", provider = "codex" }

[[hooks]]
id = "turn-failed"
event = "turn.*"
command = "/usr/bin/true"
when = { outcome = "failed" }

[[hooks]]
id = "workspace-cleaned"
event = "workspace.updated"
command = "/usr/bin/true"
when = { workspace_id = "test-workspace", status = "cleaned" }

[[hooks]]
id = "workspace-other"
event = "workspace.updated"
command = "/usr/bin/true"
when = { workspace_id = "other-workspace" }

[[hooks]]
id = "task-running"
event = "background_task.started"
command = "/usr/bin/true"
when = { status = "running" }

[[hooks]]
id = "task-failed"
event = "background_task.started"
command = "/usr/bin/true"
when = { status = "failed" }
"#,
    );

    let approval = run(home.path(), &["hooks", "test", "approval.waiting"]);
    assert!(approval.status.success(), "{}", text(&approval));
    let stdout = String::from_utf8_lossy(&approval.stdout);
    assert!(
        stdout.contains("\"event\": \"approval.waiting\""),
        "{stdout}"
    );
    assert!(
        stdout.contains("skipping hook `approval-approved`"),
        "{stdout}"
    );
    assert_eq!(
        stdout.matches("running `/usr/bin/true`").count(),
        1,
        "{stdout}"
    );

    let turn = run(home.path(), &["hooks", "test", "turn.ended"]);
    assert!(turn.status.success(), "{}", text(&turn));
    let stdout = String::from_utf8_lossy(&turn.stdout);
    assert!(stdout.contains("skipping hook `turn-failed`"), "{stdout}");
    assert_eq!(
        stdout.matches("running `/usr/bin/true`").count(),
        1,
        "{stdout}"
    );

    let workspace = run(home.path(), &["hooks", "test", "workspace.updated"]);
    assert!(workspace.status.success(), "{}", text(&workspace));
    let stdout = String::from_utf8_lossy(&workspace.stdout);
    assert!(
        stdout.contains("skipping hook `workspace-other`"),
        "{stdout}"
    );
    assert_eq!(
        stdout.matches("running `/usr/bin/true`").count(),
        1,
        "{stdout}"
    );

    let task = run(home.path(), &["hooks", "test", "background_task.started"]);
    assert!(task.status.success(), "{}", text(&task));
    let stdout = String::from_utf8_lossy(&task.stdout);
    assert!(stdout.contains("skipping hook `task-failed`"), "{stdout}");
    assert_eq!(
        stdout.matches("running `/usr/bin/true`").count(),
        1,
        "{stdout}"
    );

    let unknown = run(home.path(), &["hooks", "test", "turn.finish"]);
    assert!(!unknown.status.success());
    assert!(
        text(&unknown).contains("unknown hook event `turn.finish`"),
        "{}",
        text(&unknown)
    );
}

#[test]
fn hooks_log_reads_empty_store_and_filters_by_status() {
    let home = tempfile::tempdir().expect("temp HOME");
    let all = run(home.path(), &["hooks", "log", "--limit", "5"]);
    assert!(all.status.success(), "{}", text(&all));
    assert!(
        String::from_utf8_lossy(&all.stdout).contains("no hook deliveries recorded yet"),
        "{}",
        text(&all)
    );
    let filtered = run(home.path(), &["hooks", "log", "--status", "dead_letter"]);
    assert!(filtered.status.success(), "{}", text(&filtered));
    assert!(
        String::from_utf8_lossy(&filtered.stdout)
            .contains("no hook deliveries recorded with status `dead_letter` yet"),
        "{}",
        text(&filtered)
    );
}
