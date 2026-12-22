//! Session record cleanup behavior of the CLI-backed adapters against fake executables.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, Method, StatusCode, Uri, header::AUTHORIZATION};
use axum::routing::delete;
use braid_adapters::antigravity::AntigravityAdapter;
use braid_adapters::codex::CodexAdapter;
use braid_adapters::opencode::OpenCodeAdapter;
use braid_core::ports::{ProviderAdapter, ProviderSessionCleanup};
use tempfile::tempdir;

const SESSION_ID: &str = "11111111-2222-3333-4444-555555555555";

fn fake_cli(dir: &Path, name: &str, log: &Path, exit_code: i32, stderr: &str) -> PathBuf {
    let path = dir.join(name);
    let body = format!(
        "#!/bin/sh\n\
         printf 'args=%s\\n' \"$*\" > '{log}'\n\
         printf 'home=%s\\n' \"$HOME\" >> '{log}'\n\
         printf 'prefix=%s\\n' \"${{CLEANUP_TEST_PREFIX:-}}\" >> '{log}'\n\
         printf '%s' '{stderr}' >&2\n\
         exit {exit_code}\n",
        log = log.display(),
    );
    fs::write(&path, body).expect("write fake cli script");
    let mut permissions = fs::metadata(&path).expect("script metadata").permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&path, permissions).expect("chmod fake cli script");
    path
}

#[tokio::test]
async fn codex_cleanup_runs_cli_and_reports_success() {
    let dir = tempdir().expect("temp dir");
    let home = dir.path().join("home");
    fs::create_dir_all(&home).expect("create home");
    let log = dir.path().join("codex.log");
    let script = fake_cli(dir.path(), "fake-codex.sh", &log, 0, "");

    let adapter = CodexAdapter::with_command(script.to_string_lossy().into_owned(), Vec::new())
        .with_env("CLEANUP_TEST_PREFIX", "codex-env");

    let outcome = adapter
        .delete_session_records(&home, SESSION_ID)
        .await
        .expect("cleanup succeeds");
    assert_eq!(outcome, ProviderSessionCleanup::Deleted { removed: 1 });

    let logged = fs::read_to_string(&log).expect("read log");
    assert!(
        logged.contains(&format!("args=delete --force {SESSION_ID}")),
        "{logged}"
    );
    assert!(logged.contains("prefix=codex-env"), "{logged}");
    assert!(
        logged.contains(&format!("home={}", home.display())),
        "{logged}"
    );
}

#[tokio::test]
async fn codex_cleanup_failure_falls_back_to_local_records_or_errors() {
    let dir = tempdir().expect("temp dir");
    let home = dir.path().join("home");
    fs::create_dir_all(&home).expect("create home");
    let log = dir.path().join("codex-fail.log");
    let script = fake_cli(dir.path(), "fake-codex-fail.sh", &log, 1, "delete failed");
    let adapter = CodexAdapter::with_command(script.to_string_lossy().into_owned(), Vec::new());

    let error = adapter
        .delete_session_records(&home, SESSION_ID)
        .await
        .expect_err("no local record and failing CLI should error");
    assert!(error.to_string().contains("delete failed"), "{error}");

    let local_record = home
        .join(".codex")
        .join("sessions")
        .join("2026")
        .join(format!("rollout-2026-12-22T10-00-00-{SESSION_ID}.jsonl"));
    fs::create_dir_all(local_record.parent().expect("record parent")).expect("create sessions");
    fs::write(&local_record, "session\n").expect("write local record");

    let error = adapter
        .delete_session_records(&home, SESSION_ID)
        .await
        .expect_err("CLI failure with removed local rollout must still report an error");
    let message = error.to_string();
    assert!(message.contains("delete failed"), "{message}");
    assert!(message.contains("rollout"), "{message}");
    assert!(!local_record.exists());
}

#[tokio::test]
async fn codex_cleanup_rejects_option_like_session_id() {
    let dir = tempdir().expect("temp dir");
    let home = dir.path().join("home");
    fs::create_dir_all(&home).expect("create home");
    let log = dir.path().join("codex-option.log");
    let script = fake_cli(dir.path(), "fake-codex-option.sh", &log, 0, "");
    let adapter = CodexAdapter::with_command(script.to_string_lossy().into_owned(), Vec::new());

    for invalid in ["-n", "--help", "-"] {
        let error = adapter
            .delete_session_records(&home, invalid)
            .await
            .expect_err("option-like session id must be rejected");
        assert!(
            error.to_string().contains("must not start with `-`"),
            "{error}"
        );
    }
    assert!(
        !log.exists(),
        "the CLI must not run for invalid session ids"
    );
}

#[tokio::test]
async fn opencode_cleanup_runs_session_delete() {
    let dir = tempdir().expect("temp dir");
    let home = dir.path().join("home");
    fs::create_dir_all(&home).expect("create home");
    let log = dir.path().join("opencode.log");
    let script = fake_cli(dir.path(), "fake-opencode.sh", &log, 0, "");
    let adapter = OpenCodeAdapter::new().with_executable(script);

    let outcome = adapter
        .delete_session_records(&home, SESSION_ID)
        .await
        .expect("cleanup succeeds");
    assert_eq!(outcome, ProviderSessionCleanup::Deleted { removed: 1 });

    let logged = fs::read_to_string(&log).expect("read log");
    assert!(
        logged.contains(&format!("args=session delete {SESSION_ID}")),
        "{logged}"
    );
    assert!(
        logged.contains(&format!("home={}", home.display())),
        "{logged}"
    );
}

#[tokio::test]
async fn opencode_cleanup_failure_returns_error() {
    let dir = tempdir().expect("temp dir");
    let home = dir.path().join("home");
    fs::create_dir_all(&home).expect("create home");
    let log = dir.path().join("opencode-fail.log");
    let script = fake_cli(
        dir.path(),
        "fake-opencode-fail.sh",
        &log,
        1,
        "session missing",
    );
    let adapter = OpenCodeAdapter::new().with_executable(script);

    let error = adapter
        .delete_session_records(&home, SESSION_ID)
        .await
        .expect_err("failing CLI should error");
    assert!(error.to_string().contains("session missing"), "{error}");
}

type RecordedDelete = (String, String, Option<String>);

#[derive(Clone)]
struct DeleteServerState {
    recorded: Arc<Mutex<Vec<RecordedDelete>>>,
}

async fn record_delete(
    State(state): State<DeleteServerState>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> StatusCode {
    let auth = headers
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    state.recorded.lock().expect("recorded lock").push((
        method.to_string(),
        uri.path().to_owned(),
        auth,
    ));
    if id == "missing-session" {
        StatusCode::NOT_FOUND
    } else {
        StatusCode::OK
    }
}

#[tokio::test]
async fn opencode_attached_server_cleanup_deletes_over_http() {
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let app = Router::new()
        .route("/api/session/{id}", delete(record_delete))
        .with_state(DeleteServerState {
            recorded: recorded.clone(),
        });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind test server");
    let addr = listener.local_addr().expect("test server address");
    let task = tokio::spawn(async move {
        axum::serve(listener, app)
            .await
            .expect("test server serves");
    });
    let dir = tempdir().expect("temp dir");
    let home = dir.path().join("home");
    fs::create_dir_all(&home).expect("create home");
    let adapter = OpenCodeAdapter::new()
        .with_server_url(format!("http://{addr}"))
        .with_password("pw");

    let outcome = adapter
        .delete_session_records(&home, SESSION_ID)
        .await
        .expect("attached server cleanup succeeds");
    assert_eq!(outcome, ProviderSessionCleanup::Deleted { removed: 1 });

    let missing = adapter
        .delete_session_records(&home, "missing-session")
        .await
        .expect("missing session maps to not found");
    assert_eq!(missing, ProviderSessionCleanup::NotFound);

    let entries = recorded.lock().expect("recorded lock").clone();
    assert_eq!(entries.len(), 2, "{entries:?}");
    assert_eq!(entries[0].0, "DELETE");
    assert_eq!(entries[0].1, format!("/api/session/{SESSION_ID}"));
    assert!(
        entries[0]
            .2
            .as_deref()
            .is_some_and(|header| header.starts_with("Basic ")),
        "{entries:?}"
    );
    assert_eq!(entries[1].0, "DELETE");
    assert_eq!(entries[1].1, "/api/session/missing-session");
    task.abort();
}

#[tokio::test]
async fn antigravity_cleanup_runs_conversations_clean() {
    let dir = tempdir().expect("temp dir");
    let home = dir.path().join("home");
    fs::create_dir_all(&home).expect("create home");
    let log = dir.path().join("antigravity.log");
    let script = fake_cli(dir.path(), "fake-agy.sh", &log, 0, "");
    let adapter = AntigravityAdapter::new()
        .with_program(
            script.to_string_lossy().into_owned(),
            vec!["acp".to_owned()],
            vec!["--version".to_owned()],
            vec!["models".to_owned()],
        )
        .with_env(vec![(
            "CLEANUP_TEST_PREFIX".to_owned(),
            "agy-env".to_owned(),
        )]);

    let outcome = adapter
        .delete_session_records(&home, SESSION_ID)
        .await
        .expect("cleanup succeeds");
    assert_eq!(outcome, ProviderSessionCleanup::Deleted { removed: 1 });

    let logged = fs::read_to_string(&log).expect("read log");
    assert!(
        logged.contains(&format!("args=conversations clean -y {SESSION_ID}")),
        "{logged}"
    );
    assert!(logged.contains("prefix=agy-env"), "{logged}");
    assert!(
        logged.contains(&format!("home={}", home.display())),
        "{logged}"
    );
}

#[tokio::test]
async fn antigravity_cleanup_failure_returns_error() {
    let dir = tempdir().expect("temp dir");
    let home = dir.path().join("home");
    fs::create_dir_all(&home).expect("create home");
    let log = dir.path().join("antigravity-fail.log");
    let script = fake_cli(dir.path(), "fake-agy-fail.sh", &log, 2, "cleanup rejected");
    let adapter = AntigravityAdapter::new().with_program(
        script.to_string_lossy().into_owned(),
        vec!["acp".to_owned()],
        vec!["--version".to_owned()],
        vec!["models".to_owned()],
    );

    let error = adapter
        .delete_session_records(&home, SESSION_ID)
        .await
        .expect_err("failing CLI should error");
    assert!(error.to_string().contains("cleanup rejected"), "{error}");
}
