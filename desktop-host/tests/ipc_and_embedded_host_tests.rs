//! End-to-end checks for the desktop shell's embedded host, configuration and native helpers.

use std::cell::Cell;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use braid_core::HostConfig;
use braid_core::ports::SecretStore;
use braid_desktop_host::{
    ExitAction, LocalHostEndpoint, commands, decide_exit_request, handle_exit_event,
    handle_exit_request, logging, secret, start_local_host, start_local_host_with_secret_store,
};
use braid_protocol::host::HostKind;
use futures_util::{SinkExt, StreamExt};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::http::header;

/// An isolated stand-in for the host's `~/.braid` directory. Every config and log case gets its
/// own temp directory, so the developer's real home directory is never read or written.
fn isolated_braid_home() -> tempfile::TempDir {
    tempfile::tempdir().expect("isolated Braid home")
}

#[tokio::test]
async fn embedded_host_binds_loopback_with_ephemeral_token_and_releases_it() {
    let dir = tempfile::tempdir().expect("temp data dir");
    let handle = start_local_host(dir.path().to_path_buf()).expect("embedded host starts");
    let endpoint = handle.endpoint();

    assert_eq!(endpoint.session_token.len(), 64);
    assert!(
        endpoint
            .session_token
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
        "session token must be lowercase hex"
    );
    assert!(endpoint.host_id.len() >= 32);
    assert!(endpoint.http_url.starts_with("http://127.0.0.1:"));
    assert!(endpoint.ws_url.starts_with("ws://127.0.0.1:"));
    assert!(endpoint.proxy_url.starts_with("http://127.0.0.1:"));
    assert_ne!(
        endpoint.proxy_url.trim_start_matches("http://").to_owned(),
        endpoint.http_url.trim_start_matches("http://").to_owned(),
        "the proxy relay must listen on its own loopback port"
    );
    let proxy_addr = endpoint.proxy_url.trim_start_matches("http://").to_owned();
    tokio::net::TcpStream::connect(proxy_addr)
        .await
        .expect("the loopback proxy relay must accept connections");

    let health = get_health(&endpoint).await;
    assert!(health.contains("200 OK"), "health response: {health}");
    assert!(
        health.contains(&endpoint.host_id),
        "health body must report the host id"
    );

    let rejected = connect_ws(&endpoint, "https://evil.example").await;
    match rejected {
        Err(error) => assert!(
            error.to_string().contains("403"),
            "disallowed origin should be forbidden, got: {error}"
        ),
        Ok(_) => panic!("a foreign origin must not upgrade"),
    }

    let rejected_tauri = connect_ws(&endpoint, "tauri://localhost").await;
    match rejected_tauri {
        Err(error) => assert!(
            error.to_string().contains("403"),
            "the retired Tauri origin should be forbidden, got: {error}"
        ),
        Ok(_) => panic!("a Tauri origin must not upgrade"),
    }

    let (mut stream, response) = connect_ws(&endpoint, "app://braid")
        .await
        .expect("the Electron origin upgrades");
    assert_eq!(
        response
            .headers()
            .get(header::SEC_WEBSOCKET_PROTOCOL)
            .and_then(|value| value.to_str().ok()),
        Some("braid.v1")
    );
    let ready = tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await
        .expect("ready frame arrives");
    assert!(ready.is_some(), "the accepted socket sends a ready frame");
    let _ = stream.close(None).await;

    let addr = endpoint.http_url.trim_start_matches("http://").to_owned();
    handle.shutdown().await;
    assert!(
        tokio::net::TcpStream::connect(&addr).await.is_err(),
        "shutdown must release the listener"
    );

    let restarted = start_local_host(dir.path().to_path_buf()).expect("host restarts");
    assert_eq!(
        restarted.endpoint().host_id,
        endpoint.host_id,
        "host id is stable across restarts"
    );
    restarted.shutdown().await;
}

#[tokio::test]
async fn keyring_mock_store_round_trips_without_a_keychain_prompt() {
    let store = secret::mock_store().expect("mock store");
    let key = "remote-host-token";
    assert_eq!(store.get(key).await.expect("read missing"), None);
    store.set(key, "secret-value").await.expect("write");
    assert_eq!(
        store.get(key).await.expect("read present").as_deref(),
        Some("secret-value")
    );
    store.delete(key).await.expect("delete");
    assert_eq!(store.get(key).await.expect("read after delete"), None);
    store.set(key, "again").await.expect("rewrite");
    store.delete(key).await.expect("idempotent delete");
}

#[test]
fn command_helpers_are_invocable_without_a_webview() {
    assert_eq!(
        commands::resolve_window_action("minimize"),
        Ok(commands::WindowAction::Minimize)
    );
    assert_eq!(
        commands::resolve_window_action("maximize"),
        Ok(commands::WindowAction::Maximize)
    );
    assert_eq!(
        commands::resolve_window_action("close"),
        Ok(commands::WindowAction::Close)
    );
    assert!(commands::resolve_window_action("explode").is_err());

    assert!(commands::open_in_editor("   ", None).is_err());
}

struct EditorFixture {
    _root: tempfile::TempDir,
    directory: PathBuf,
    file: PathBuf,
}

fn editor_fixture() -> EditorFixture {
    let root = tempfile::tempdir().expect("isolated project root");
    let directory = root.path().join("project");
    std::fs::create_dir_all(&directory).expect("project directory");
    let file = directory.join("notes.txt");
    std::fs::write(&file, "notes\n").expect("project file");
    EditorFixture {
        directory: std::fs::canonicalize(&directory).expect("canonical project directory"),
        file: std::fs::canonicalize(&file).expect("canonical project file"),
        _root: root,
    }
}

#[test]
fn editor_launch_spec_rejects_unapproved_editors_and_unsafe_paths() {
    let fixture = editor_fixture();
    let valid = fixture.directory.to_string_lossy().into_owned();

    // The helper only builds a spec: rejecting a request cannot have spawned a process.
    for editor in ["/bin/sh", "powershell", "code --eval"] {
        assert!(
            commands::editor_launch_spec(&valid, Some(editor)).is_err(),
            "unapproved editor {editor:?} must be rejected before any process launch"
        );
    }

    let missing = fixture.directory.join("missing.txt");
    let unsafe_paths = [
        "-flag".to_owned(),
        "file:///etc/passwd".to_owned(),
        "&calc.exe".to_owned(),
        missing.to_string_lossy().into_owned(),
    ];
    for path in &unsafe_paths {
        assert!(
            commands::editor_launch_spec(path, None).is_err(),
            "unsafe path {path:?} must be rejected before any process launch"
        );
    }
}

#[test]
fn editor_launch_spec_builds_shell_free_platform_command() {
    let fixture = editor_fixture();

    for target in [&fixture.directory, &fixture.file] {
        let canonical = target.to_string_lossy().into_owned();
        for editor in [None, Some("vscode"), Some("cursor"), Some("zed")] {
            let label = format!("{} with {editor:?}", target.display());
            let spec = commands::editor_launch_spec(&canonical, editor)
                .unwrap_or_else(|error| panic!("{label} must be accepted: {error}"));
            assert!(spec.non_blocking, "{label} must use non-blocking spawn()");
            assert_ne!(spec.program, "cmd", "{label} must never use cmd /C");
            let args: Vec<&str> = spec.args.iter().map(String::as_str).collect();
            assert!(!args.contains(&"/C"), "{label} must never use cmd /C");
            assert_eq!(
                args.last().copied(),
                Some(canonical.as_str()),
                "{label} must pass the canonical path"
            );

            #[cfg(target_os = "macos")]
            {
                assert_eq!(spec.program, "open", "{label}");
                if let Some(editor) = editor {
                    assert_eq!(args.len(), 4, "{label}: {args:?}");
                    assert_eq!(args[0], "-a", "{label}: {args:?}");
                    assert_eq!(args[2], "--", "{label}: {args:?}");
                    let app = args[1].to_ascii_lowercase();
                    let expected = match editor {
                        "vscode" => "visual studio code",
                        "cursor" => "cursor",
                        "zed" => "zed",
                        other => panic!("unexpected allowlisted editor {other}"),
                    };
                    assert_eq!(app, expected, "{label}: {args:?}");
                } else {
                    assert_eq!(args, vec!["--", canonical.as_str()], "{label}");
                }
            }

            #[cfg(target_os = "windows")]
            {
                if editor.is_none() {
                    assert_eq!(spec.program, "explorer.exe", "{label}");
                    assert_eq!(args, vec![canonical.as_str()], "{label}");
                } else {
                    assert_ne!(spec.program.to_ascii_lowercase(), "cmd", "{label}");
                    assert_eq!(args, vec!["--", canonical.as_str()], "{label}");
                }
            }

            #[cfg(all(unix, not(target_os = "macos")))]
            {
                if editor.is_none() {
                    assert_eq!(spec.program, "xdg-open", "{label}");
                    assert_eq!(args, vec![canonical.as_str()], "{label}");
                } else {
                    assert_eq!(args, vec!["--", canonical.as_str()], "{label}");
                }
            }
        }
    }
}

struct RevealFixture {
    _root: tempfile::TempDir,
    project_file: PathBuf,
    worktrees_directory: PathBuf,
    worktree_file: PathBuf,
    data_file: PathBuf,
}

fn reveal_fixture() -> RevealFixture {
    let root = tempfile::tempdir().expect("isolated project root");
    let data_dir = root.path().join("data");
    let project = root.path().join("project");
    fs::create_dir_all(&data_dir).expect("isolated data dir");
    fs::create_dir_all(&project).expect("project directory");
    let project_file = project.join("note.txt");
    fs::write(&project_file, "hello\n").expect("project file");
    // A managed worktree checkout lives under the data directory, like the real host layout.
    let worktrees_directory = data_dir.join("worktrees");
    let worktree_checkout = worktrees_directory.join("repo");
    fs::create_dir_all(&worktree_checkout).expect("worktree checkout");
    let worktree_file = worktree_checkout.join("notes.txt");
    fs::write(&worktree_file, "worktree\n").expect("worktree file");
    let data_file = data_dir.join("secret.txt");
    fs::write(&data_file, "secret\n").expect("data-dir file");
    RevealFixture {
        project_file: fs::canonicalize(&project_file).expect("canonical project file"),
        worktrees_directory: fs::canonicalize(&worktrees_directory)
            .expect("canonical worktrees directory"),
        worktree_file: fs::canonicalize(&worktree_file).expect("canonical worktree file"),
        data_file: fs::canonicalize(&data_file).expect("canonical data-dir file"),
        _root: root,
    }
}

#[test]
fn reveal_in_file_manager_spec_rejects_unsafe_paths() {
    let fixture = reveal_fixture();
    let missing = fixture._root.path().join("missing.txt");
    let relative = PathBuf::from("relative/note.txt");

    for path in [missing.as_path(), relative.as_path()] {
        let err = commands::reveal_in_file_manager_spec(&path.to_string_lossy())
            .expect_err(&format!("path {} must be rejected", path.to_string_lossy()));
        assert!(
            !err.to_lowercase().contains("spawn"),
            "rejection must happen before launch: {err}"
        );
    }

    for path in [
        "-flag",
        "bad\u{0007}path",
        "file:///tmp/note.txt",
        "https://example.com",
    ] {
        let err = commands::reveal_in_file_manager_spec(path)
            .expect_err(&format!("unsafe path {path:?} must be rejected"));
        assert!(
            !err.to_lowercase().contains("spawn"),
            "rejection must happen before launch: {err}"
        );
    }
}

#[test]
fn reveal_and_editor_specs_accept_existing_absolute_paths() {
    let fixture = reveal_fixture();

    for target in [
        &fixture.project_file,
        &fixture.worktrees_directory,
        &fixture.worktree_file,
        &fixture.data_file,
    ] {
        let canonical = target.to_string_lossy().into_owned();
        let (_program, args) = commands::reveal_in_file_manager_spec(&canonical)
            .unwrap_or_else(|error| panic!("{} must be revealable: {error}", target.display()));
        assert_eq!(args, vec![canonical.clone()], "reveal passes one path arg");

        let spec = commands::editor_launch_spec(&canonical, None)
            .unwrap_or_else(|error| panic!("{} must be openable: {error}", target.display()));
        assert_eq!(
            spec.args.last().map(String::as_str),
            Some(canonical.as_str()),
            "editor launch passes the canonical path"
        );
    }
}

#[test]
fn reveal_in_file_manager_spec_builds_shell_free_platform_command() {
    let fixture = reveal_fixture();
    let canonical = fixture.project_file.to_string_lossy().into_owned();
    let (program, args) = commands::reveal_in_file_manager_spec(&canonical)
        .expect("canonical absolute file must be revealable");
    assert_ne!(program, "cmd", "reveal must never use cmd /C");
    assert_eq!(
        args.len(),
        1,
        "reveal passes exactly one validated path arg"
    );
    assert_eq!(args[0], canonical);
    assert!(
        !args[0].starts_with('-'),
        "validated reveal path must not be an option"
    );

    #[cfg(target_os = "macos")]
    assert_eq!(program, "open");

    #[cfg(target_os = "windows")]
    assert_eq!(program, "explorer");

    #[cfg(all(unix, not(target_os = "macos")))]
    assert_eq!(program, "xdg-open");
}

#[tokio::test]
async fn absent_config_starts_with_defaults_and_embedded_host_kind() {
    let home = isolated_braid_home();
    assert!(!HostConfig::path_in(home.path()).exists());

    let handle = start_local_host(home.path().to_path_buf()).expect("defaults on absent config");
    let descriptor = handle.descriptor();
    assert_eq!(descriptor.kind, HostKind::LocalEmbedded);

    let limits = handle.runtime_limits();
    assert_eq!(limits.outbox_poll_interval_ms, 1_000);
    assert_eq!(limits.maintenance_interval_secs, 300);
    assert_eq!(limits.watchdog_streaming_timeout_secs, 120);
    assert_eq!(limits.watchdog_reasoning_timeout_secs, 300);
    assert_eq!(limits.watchdog_tool_timeout_secs, 600);
    assert_eq!(limits.idle_process_reap_secs, 60);

    let origins = handle.allowed_origins();
    assert!(origins.iter().any(|origin| origin == "app://braid"));
    handle.shutdown().await;
}

// --- AC-012 boundary 2: valid config reaches descriptor, allowlist and all six intervals. ---

#[tokio::test]
async fn valid_config_drives_descriptor_origins_and_all_six_intervals() {
    let home = isolated_braid_home();
    std::fs::write(
        HostConfig::path_in(home.path()),
        r#"
display_name = "Braid Desktop Test Host"
allowed_origins = ["https://app.example", "https://admin.example"]
outbox_poll_interval_ms = 250
maintenance_interval_secs = 30
watchdog_streaming_timeout_secs = 15
watchdog_reasoning_timeout_secs = 45
watchdog_tool_timeout_secs = 90
idle_process_reap_secs = 60
"#,
    )
    .expect("write config");

    let handle = start_local_host(home.path().to_path_buf()).expect("valid config starts");
    let descriptor = handle.descriptor();
    assert_eq!(descriptor.kind, HostKind::LocalEmbedded);
    assert_eq!(descriptor.display_name, "Braid Desktop Test Host");

    let origins = handle.allowed_origins();
    assert!(origins.iter().any(|origin| origin == "https://app.example"));
    assert!(
        origins
            .iter()
            .any(|origin| origin == "https://admin.example")
    );

    let limits = handle.runtime_limits();
    assert_eq!(limits.outbox_poll_interval_ms, 250);
    assert_eq!(limits.maintenance_interval_secs, 30);
    assert_eq!(limits.watchdog_streaming_timeout_secs, 15);
    assert_eq!(limits.watchdog_reasoning_timeout_secs, 45);
    assert_eq!(limits.watchdog_tool_timeout_secs, 90);
    assert_eq!(limits.idle_process_reap_secs, 60);
    handle.shutdown().await;
}

// --- AC-012 boundary 3: malformed TOML, wrong type and zero interval fail closed. ---

#[tokio::test]
async fn invalid_configs_fail_closed_and_leave_no_bound_listener() {
    for (label, contents) in [
        ("malformed", "display_name = [broken\n"),
        ("wrong type", "outbox_poll_interval_ms = \"fast\"\n"),
        ("zero interval", "outbox_poll_interval_ms = 0\n"),
    ] {
        let home = isolated_braid_home();
        let path = HostConfig::path_in(home.path());
        std::fs::write(&path, contents).expect("write invalid config");
        let error = match start_local_host(home.path().to_path_buf()) {
            Ok(handle) => {
                handle.shutdown().await;
                panic!("{label} config must fail closed before binding");
            }
            Err(error) => error,
        };
        assert!(
            error.to_lowercase().contains("config"),
            "{label} error must name the config cause: {error}"
        );

        // A valid config in the same directory starts cleanly, proving the failed attempt
        // neither bound a listener nor left a stale host behind.
        std::fs::write(&path, "").expect("replace invalid config");
        let recovered = start_local_host(home.path().to_path_buf())
            .unwrap_or_else(|retry| panic!("{label} failure must not poison startup: {retry}"));
        recovered.shutdown().await;
    }
}

// --- AC-012 boundary 4: a test-provided SecretStore is injected into server state. ---

#[tokio::test]
async fn injected_secret_store_round_trips_without_a_keychain_prompt() {
    let home = isolated_braid_home();
    let store: Arc<dyn SecretStore> = Arc::new(secret::mock_store().expect("mock store"));
    let handle = start_local_host_with_secret_store(home.path().to_path_buf(), Arc::clone(&store))
        .expect("host with injected store");

    let injected = handle.secret_store();
    assert!(
        Arc::ptr_eq(&store, &injected),
        "the exact test store must be injected into server state"
    );
    injected
        .set("desktop-probe", "round-trip")
        .await
        .expect("set through injected store");
    assert_eq!(
        injected
            .get("desktop-probe")
            .await
            .expect("get through injected store")
            .as_deref(),
        Some("round-trip")
    );
    handle.shutdown().await;
}

// --- AC-012 boundary 5: app origin is always allowed and debug origins include Vite. ---

#[test]
fn debug_build_allows_vite_origins_and_app_origin_is_always_allowed() {
    let origins = braid_desktop_host::allowed_origins();
    assert!(
        origins.iter().any(|origin| origin == "app://braid"),
        "the Electron production origin must always be allowed: {origins:?}"
    );
    assert!(
        !origins.iter().any(|origin| origin == "tauri://localhost"),
        "Tauri origins must not be allowed: {origins:?}"
    );
    assert!(
        !origins
            .iter()
            .any(|origin| origin == "http://tauri.localhost"),
        "Tauri origins must not be allowed: {origins:?}"
    );
    #[cfg(debug_assertions)]
    {
        assert!(
            origins
                .iter()
                .any(|origin| origin == "http://localhost:5173")
        );
        assert!(
            origins
                .iter()
                .any(|origin| origin == "http://127.0.0.1:5173")
        );
    }
}

// --- AC-012 boundary 6: active-turn exit guard and observable runtime shutdown. ---

#[tokio::test]
async fn exit_guard_blocks_unconfirmed_active_exit_and_shuts_down_when_allowed() {
    assert_eq!(decide_exit_request(true, false), ExitAction::Block);
    assert_eq!(decide_exit_request(true, true), ExitAction::Allow);
    assert_eq!(decide_exit_request(false, false), ExitAction::Allow);

    let home = isolated_braid_home();
    let handle = start_local_host(home.path().to_path_buf()).expect("host for exit guard");
    let addr = handle
        .endpoint()
        .http_url
        .trim_start_matches("http://")
        .to_owned();

    assert_eq!(
        handle_exit_request(&handle, true, false).await,
        ExitAction::Block
    );
    assert!(
        !handle.runtime_is_shutdown(),
        "a blocked exit must not shut the runtime down"
    );
    assert!(
        tokio::net::TcpStream::connect(addr.as_str()).await.is_ok(),
        "a blocked exit must leave the host serving"
    );

    assert_eq!(
        handle_exit_request(&handle, false, false).await,
        ExitAction::Allow
    );
    assert!(
        handle.runtime_is_shutdown(),
        "an idle exit must invoke RuntimeHandle::shutdown()"
    );
    assert!(
        tokio::net::TcpStream::connect(addr.as_str()).await.is_err(),
        "an allowed exit must release the listener"
    );

    let confirmed_home = isolated_braid_home();
    let confirmed =
        start_local_host(confirmed_home.path().to_path_buf()).expect("host for confirmed exit");
    assert_eq!(
        handle_exit_request(&confirmed, true, true).await,
        ExitAction::Allow
    );
    assert!(
        confirmed.runtime_is_shutdown(),
        "a user-confirmed exit during a turn must shut the runtime down"
    );
}

// The quit confirmation is injected as a predicate so no native prompt is shown and each
// prompt can be counted. Window close no longer exits, so only the application exit guard uses it.
fn scripted_confirm<'a>(
    prompts: &'a Cell<usize>,
    answers: &'a [bool],
) -> impl Fn(bool) -> bool + 'a {
    move |_busy: bool| {
        let index = prompts.get().min(answers.len().saturating_sub(1));
        prompts.set(prompts.get() + 1);
        answers.get(index).copied().unwrap_or(false)
    }
}

#[tokio::test]
async fn declined_busy_application_exit_blocks_and_prompts_again_on_retry() {
    let home = isolated_braid_home();
    let handle = start_local_host(home.path().to_path_buf()).expect("host for a busy exit");
    let endpoint = handle.endpoint();
    let prompts = Cell::new(0);
    let confirm = scripted_confirm(&prompts, &[false, false]);

    assert_eq!(
        handle_exit_event(&handle, true, &confirm).await,
        ExitAction::Block,
        "an unconfirmed busy application exit must be cancelled"
    );
    assert_eq!(prompts.get(), 1, "the first busy exit must prompt once");
    assert!(!handle.runtime_is_shutdown());
    assert!(
        get_health(&endpoint).await.contains("200 OK"),
        "a declined busy exit must keep the host serving"
    );

    assert_eq!(
        handle_exit_event(&handle, true, &confirm).await,
        ExitAction::Block,
        "a retried busy exit must still be cancelled"
    );
    assert_eq!(
        prompts.get(),
        2,
        "a declined exit must prompt again on retry"
    );
    assert!(get_health(&endpoint).await.contains("200 OK"));
    handle.shutdown().await;
}

#[tokio::test]
async fn confirmed_busy_exit_shuts_down_once_and_repeated_request_does_not_reprompt() {
    let home = isolated_braid_home();
    let handle = start_local_host(home.path().to_path_buf()).expect("host for a confirmed exit");
    let endpoint = handle.endpoint();
    let addr = endpoint.http_url.trim_start_matches("http://").to_owned();
    let prompts = Cell::new(0);
    let confirm = scripted_confirm(&prompts, &[true]);

    assert_eq!(
        handle_exit_event(&handle, true, &confirm).await,
        ExitAction::Allow,
        "a confirmed busy exit must shut the host down"
    );
    assert_eq!(
        prompts.get(),
        1,
        "a confirmed busy exit prompts exactly once"
    );
    assert!(handle.runtime_is_shutdown());
    assert!(
        tokio::net::TcpStream::connect(addr.as_str()).await.is_err(),
        "a confirmed busy exit must release the listener"
    );

    assert_eq!(
        handle_exit_event(&handle, true, &confirm).await,
        ExitAction::Allow,
        "a repeated request after shutdown must pass without another prompt"
    );
    assert_eq!(prompts.get(), 1, "a shutdown host must not prompt again");
    assert!(handle.runtime_is_shutdown());
    assert!(tokio::net::TcpStream::connect(addr.as_str()).await.is_err());
}

#[tokio::test]
async fn idle_exit_confirms_before_shutting_down_and_can_be_cancelled() {
    let home = isolated_braid_home();
    let handle = start_local_host(home.path().to_path_buf()).expect("host for an idle exit");
    let addr = handle
        .endpoint()
        .http_url
        .trim_start_matches("http://")
        .to_owned();
    let prompts = Cell::new(0);
    let decline = scripted_confirm(&prompts, &[false]);
    assert_eq!(
        handle_exit_event(&handle, false, &decline).await,
        ExitAction::Block,
        "a declined idle exit must be cancelled"
    );
    assert_eq!(
        prompts.get(),
        1,
        "an idle exit must still ask for confirmation"
    );
    assert!(!handle.runtime_is_shutdown());
    assert!(
        tokio::net::TcpStream::connect(addr.as_str()).await.is_ok(),
        "a declined idle exit must keep the host serving"
    );

    let accept = scripted_confirm(&prompts, &[true]);
    assert_eq!(
        handle_exit_event(&handle, false, &accept).await,
        ExitAction::Allow,
        "a confirmed idle exit must be allowed"
    );
    assert_eq!(prompts.get(), 2, "a confirmed idle exit prompts once");
    assert!(handle.runtime_is_shutdown());
    assert!(tokio::net::TcpStream::connect(addr.as_str()).await.is_err());
}

// --- AC-012 boundary 8: rotating log file and five-class redaction with UUID preservation. ---

#[test]
fn rotating_logs_are_created_and_redact_credentials_but_keep_uuids() {
    let home = isolated_braid_home();
    let log_file = logging::init_for_data_dir(home.path()).expect("rotate log init");
    assert!(log_file.starts_with(home.path().join("logs")));
    let log_name = log_file
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    assert!(
        log_name.starts_with("braid.log."),
        "the daily log name must start with braid.log., got {log_name}"
    );
    let date_suffix = log_name.strip_prefix("braid.log.").unwrap_or_default();
    assert_eq!(
        date_suffix.len(),
        10,
        "the daily log must carry a YYYY-MM-DD suffix, got {log_name}"
    );
    assert!(
        date_suffix.bytes().enumerate().all(|(index, byte)| {
            if index == 4 || index == 7 {
                byte == b'-'
            } else {
                byte.is_ascii_digit()
            }
        }),
        "the daily log suffix must be a calendar date, got {log_name}"
    );
    assert!(
        log_file.exists(),
        "the rolling appender must create a log file"
    );

    let uuid = "550e8400-e29b-41d4-a716-446655440000";
    let hex = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let base64url = "QWxhZGRpbjpPcGVuU2VzYW1lS2V5MjAyNg";
    let authorization = "Bearer SENSITIVE_AUTHORIZATION_VALUE";
    let cookie = "braid_session=SENSITIVE_COOKIE_VALUE";
    let subprotocol = "auth.SENSITIVE_SUBPROTOCOL_TOKEN";
    let server_password = "SENSITIVE_PASSWORD";
    let basic_secret = "SENSITIVE_BASIC";
    let probe = format!(
        "correlation_id={uuid} token={hex} b64={base64url} Authorization: {authorization} \
         Cookie: {cookie} Sec-WebSocket-Protocol: braid.v1, {subprotocol} \
         server password {server_password} Basic {basic_secret}"
    );

    let redacted = logging::redact(&probe);
    assert!(
        redacted.contains(uuid),
        "UUID must stay readable: {redacted}"
    );
    assert!(
        !redacted.contains(hex),
        "64-hex token must be masked: {redacted}"
    );
    assert!(
        !redacted.contains(base64url),
        "long Base64URL token must be masked: {redacted}"
    );
    assert!(
        !redacted.contains("SENSITIVE_AUTHORIZATION_VALUE"),
        "Authorization value must be masked: {redacted}"
    );
    assert!(
        !redacted.contains("SENSITIVE_COOKIE_VALUE"),
        "Cookie value must be masked: {redacted}"
    );
    assert!(
        !redacted.contains("SENSITIVE_SUBPROTOCOL_TOKEN"),
        "auth. subprotocol must be masked: {redacted}"
    );
    assert!(
        !redacted.contains(server_password),
        "server password value must be masked: {redacted}"
    );
    assert!(
        !redacted.contains(basic_secret),
        "Basic scheme value must be masked: {redacted}"
    );
    assert!(
        redacted.contains("server password"),
        "the password label must stay readable: {redacted}"
    );
    assert!(
        redacted.contains("Basic"),
        "the Basic scheme label must stay readable: {redacted}"
    );
    assert!(redacted.contains("braid.v1"), "protocol name must survive");
}

// AC-006 boundary: startup creates today's daily log and prunes the oldest files first so at most
// seven `braid.log*` files remain, including the active one.
#[test]
fn startup_log_pruning_keeps_today_and_at_most_seven_daily_files() {
    let home = isolated_braid_home();
    let logs = home.path().join("logs");
    std::fs::create_dir_all(&logs).expect("create isolated log directory");
    let seeded: Vec<String> = (1..=9)
        .map(|day| format!("braid.log.2020-01-{day:02}"))
        .collect();
    for name in &seeded {
        std::fs::write(logs.join(name), format!("historical {name}\n"))
            .unwrap_or_else(|error| panic!("seed {name}: {error}"));
    }

    let active = logging::init_for_data_dir(home.path()).expect("rotate log init");
    let active_name = active
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_owned();
    let suffix = active_name.strip_prefix("braid.log.").unwrap_or_default();
    assert_eq!(
        suffix.len(),
        10,
        "init must return today's active daily log named braid.log.<YYYY-MM-DD>, got {active_name}"
    );
    assert!(
        suffix.bytes().enumerate().all(|(index, byte)| {
            if index == 4 || index == 7 {
                byte == b'-'
            } else {
                byte.is_ascii_digit()
            }
        }),
        "the active log suffix must be a calendar date, got {active_name}"
    );
    assert!(
        logs.join(&active_name).exists(),
        "today's active file must be created and preserved: {active_name}"
    );
    assert!(
        !seeded.contains(&active_name),
        "the active file must be today's, not a historical fixture"
    );

    let mut present: Vec<String> = std::fs::read_dir(&logs)
        .expect("read log directory")
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            name.starts_with("braid.log").then_some(name)
        })
        .collect();
    present.sort();
    assert!(
        present.len() <= 7,
        "at most seven braid.log files including today's active file, got {present:?}"
    );
    assert!(
        present.contains(&active_name),
        "today's active file must survive pruning: {present:?}"
    );
    for pruned in &seeded[..3] {
        assert!(
            !logs.join(pruned).exists(),
            "the oldest historical file {pruned} must be pruned first: {present:?}"
        );
    }
    for kept in &seeded[3..] {
        assert!(
            logs.join(kept).exists(),
            "newer historical file {kept} must be kept: {present:?}"
        );
    }
}

// AC-006: an unterminated credential line must reach the file, redacted, when the writer drops.
#[test]
fn redacting_writer_flushes_an_unterminated_line_on_drop() {
    use std::io::Write;

    let home = isolated_braid_home();
    let log_path = home.path().join("drop-flush.log");
    let secret = "DROP_FLUSH_SENSITIVE_VALUE";
    {
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
            .expect("open drop-flush log");
        let mut writer = logging::RedactingWriter::for_file(file);
        // Deliberately no trailing newline: the line stays buffered until flush or drop.
        writer
            .write_all(format!("token={secret}").as_bytes())
            .expect("write residual credential line");
    }

    let on_disk = std::fs::read_to_string(&log_path).expect("read drop-flush log");
    assert!(
        !on_disk.is_empty(),
        "dropping the writer must flush the residual line; on-disk content: {on_disk:?}"
    );
    assert!(
        !on_disk.contains(secret),
        "the flushed line must not leak the credential; on-disk content: {on_disk:?}"
    );
    assert!(
        on_disk.contains("[redacted]"),
        "the flushed line must carry the redaction mask; on-disk content: {on_disk:?}"
    );
}

async fn raw_http(endpoint: &LocalHostEndpoint, request: String) -> String {
    let addr = endpoint.http_url.trim_start_matches("http://");
    let mut stream = tokio::net::TcpStream::connect(addr)
        .await
        .expect("connect to embedded host");
    stream
        .write_all(request.as_bytes())
        .await
        .expect("write embedded host request");
    let mut response = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut response))
        .await
        .expect("embedded host responds promptly")
        .expect("read response");
    String::from_utf8_lossy(&response).into_owned()
}

async fn get_health(endpoint: &LocalHostEndpoint) -> String {
    let addr = endpoint.http_url.trim_start_matches("http://");
    raw_http(
        endpoint,
        format!(
            "GET /api/health HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {}\r\nConnection: close\r\n\r\n",
            endpoint.session_token
        ),
    )
    .await
}

async fn connect_ws(
    endpoint: &LocalHostEndpoint,
    origin: &str,
) -> Result<
    (
        tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
        tokio_tungstenite::tungstenite::handshake::client::Response,
    ),
    tokio_tungstenite::tungstenite::Error,
> {
    let mut request = endpoint.ws_url.as_str().into_client_request()?;
    request
        .headers_mut()
        .insert(header::ORIGIN, HeaderValue::from_str(origin).unwrap());
    request.headers_mut().insert(
        header::SEC_WEBSOCKET_PROTOCOL,
        HeaderValue::from_str(&format!("braid.v1, auth.{}", endpoint.session_token)).unwrap(),
    );
    connect_async(request).await
}

async fn desktop_http_raw(
    endpoint: &LocalHostEndpoint,
    method: &str,
    path: &str,
    body: Option<String>,
) -> String {
    let addr = endpoint.http_url.trim_start_matches("http://");
    let payload = body.unwrap_or_default();
    raw_http(
        endpoint,
        format!(
            "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
            endpoint.session_token,
            payload.len()
        ),
    )
    .await
}

async fn desktop_http(
    endpoint: &LocalHostEndpoint,
    method: &str,
    path: &str,
    body: Option<String>,
) -> (String, String) {
    let response = desktop_http_raw(endpoint, method, path, body).await;
    let status = response
        .lines()
        .next()
        .unwrap_or_default()
        .trim()
        .to_owned();
    let body = response
        .split_once("\r\n\r\n")
        .map(|(_, body)| body.to_owned())
        .unwrap_or_default();
    (status, body)
}

/// AC-012/AC-018: the embedded host wires the federation registry and diagnostics export into
/// its authenticated surfaces and advertises the matching capabilities over `session.hello`.
#[tokio::test]
async fn embedded_host_wires_federation_diagnostics_and_capabilities() {
    fn record(gaps: &mut Vec<String>, ok: bool, label: String) {
        if !ok {
            gaps.push(label);
        }
    }

    let home = isolated_braid_home();
    std::fs::write(
        HostConfig::path_in(home.path()),
        "# server password SENSITIVE_CONFIG_PASSWORD\n",
    )
    .expect("write isolated home config");
    let log_dir = home.path().join("logs");
    std::fs::create_dir_all(&log_dir).expect("create isolated log directory");
    std::fs::write(
        log_dir.join("braid.log"),
        "server password SENSITIVE_LOG_PASSWORD\n",
    )
    .expect("write isolated log file");

    let store: Arc<dyn SecretStore> = Arc::new(secret::mock_store().expect("mock store"));
    let handle = start_local_host_with_secret_store(home.path().to_path_buf(), Arc::clone(&store))
        .expect("embedded host starts");
    let endpoint = handle.endpoint();
    let mut gaps: Vec<String> = Vec::new();

    let (status, body) = desktop_http(&endpoint, "GET", "/api/hosts", None).await;
    record(
        &mut gaps,
        status.contains("200 OK"),
        format!("GET /api/hosts status: {status} {body}"),
    );
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(body.trim()) {
        let empty = value
            .get("hosts")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|hosts| hosts.is_empty());
        record(
            &mut gaps,
            empty,
            format!("GET /api/hosts must start with an empty hosts array: {body}"),
        );
    } else {
        record(
            &mut gaps,
            false,
            format!("GET /api/hosts must return JSON: {body}"),
        );
    }

    let create = serde_json::json!({
        "display_name": "Remote Fixture",
        "base_url": "http://127.0.0.1:7420",
        "token": "secret-token",
    })
    .to_string();
    let (status, body) = desktop_http(&endpoint, "POST", "/api/hosts", Some(create)).await;
    record(
        &mut gaps,
        status.contains("200 OK"),
        format!("POST /api/hosts status: {status} {body}"),
    );
    let mut host_id = None;
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(body.trim()) {
        host_id = value
            .get("host_id")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);
        record(
            &mut gaps,
            host_id.is_some(),
            format!("POST /api/hosts must return host_id: {body}"),
        );
    } else {
        record(
            &mut gaps,
            false,
            format!("POST /api/hosts must return JSON: {body}"),
        );
    }
    if let Some(id) = host_id {
        let secret = store
            .get(&format!("remote_host:{id}"))
            .await
            .expect("read injected secret store");
        record(
            &mut gaps,
            secret.as_deref() == Some("secret-token"),
            format!("remote_host:{id} must hold the token, got {secret:?}"),
        );
    }

    let (status, body) = desktop_http(&endpoint, "GET", "/api/fs/list", None).await;
    record(
        &mut gaps,
        status.contains("200 OK"),
        format!("GET /api/fs/list status: {status} {body}"),
    );
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(body.trim()) {
        let canonical_home = braid_core::storage::default_home_directory()
            .and_then(|dir| std::fs::canonicalize(dir).ok())
            .map(|dir| dir.to_string_lossy().into_owned());
        let has_root = value
            .get("roots")
            .and_then(serde_json::Value::as_array)
            .zip(canonical_home.as_ref())
            .is_some_and(|(roots, home)| {
                roots
                    .iter()
                    .any(|root| root.as_str() == Some(home.as_str()))
            });
        record(
            &mut gaps,
            has_root,
            format!("GET /api/fs/list roots must include the canonical home: {body}"),
        );
    } else {
        record(
            &mut gaps,
            false,
            format!("GET /api/fs/list must return JSON: {body}"),
        );
    }

    let raw = desktop_http_raw(&endpoint, "GET", "/api/diagnostics", None).await;
    let status_line = raw.lines().next().unwrap_or_default();
    record(
        &mut gaps,
        status_line.contains("200 OK"),
        format!("GET /api/diagnostics status: {status_line}"),
    );
    let attachment = raw.lines().any(|line| {
        let lower = line.to_ascii_lowercase();
        lower.starts_with("content-disposition:") && lower.contains("attachment")
    });
    record(
        &mut gaps,
        attachment,
        "GET /api/diagnostics must carry Content-Disposition: attachment".to_owned(),
    );
    let diagnostics = raw
        .split_once("\r\n\r\n")
        .map(|(_, body)| body)
        .unwrap_or("");
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(diagnostics.trim()) {
        let config = value["config_toml"].as_str().unwrap_or_default();
        let tail = value["log_tail"].as_str().unwrap_or_default();
        record(
            &mut gaps,
            !config.is_empty() && !config.contains("SENSITIVE_CONFIG_PASSWORD"),
            format!("diagnostics config_toml must be redacted: {config}"),
        );
        record(
            &mut gaps,
            !tail.is_empty() && !tail.contains("SENSITIVE_LOG_PASSWORD"),
            format!("diagnostics log_tail must be redacted: {tail}"),
        );
    } else {
        record(
            &mut gaps,
            false,
            format!("diagnostics must return a JSON bundle: {diagnostics}"),
        );
    }

    let (mut stream, _) = connect_ws(&endpoint, "app://braid")
        .await
        .expect("rpc upgrade");
    let hello = rpc_call(
        &mut stream,
        1,
        "session.hello",
        serde_json::json!({
            "client_name": "desktop-federated-wiring",
            "protocol_version": 3,
            "min_compatible_protocol": 3,
        }),
    )
    .await;
    record(
        &mut gaps,
        hello["host"]["kind"] == serde_json::json!("local_embedded"),
        format!("session.hello must report the embedded kind: {hello}"),
    );
    let capabilities = &hello["host"]["capabilities"];
    for flag in [
        "supports_remote_fs",
        "supports_diagnostics",
        "supports_pr_sync",
        "supports_issue_sync",
        "supports_handoff",
    ] {
        record(
            &mut gaps,
            capabilities[flag] == serde_json::json!(true),
            format!("{flag} must be enabled: {capabilities}"),
        );
    }
    record(
        &mut gaps,
        capabilities["supports_sdk_bridge"] == serde_json::json!(false),
        format!("supports_sdk_bridge must stay disabled: {capabilities}"),
    );

    handle.shutdown().await;
    assert!(
        gaps.is_empty(),
        "desktop federation wiring gaps: {}",
        gaps.join(" | ")
    );
}

/// AC-012/AC-013: the embedded host advertises the same channels and its exit guard observes
/// running PTYs through the real HTTP surface, tearing everything down on a confirmed exit.
#[tokio::test]
async fn desktop_l4_wiring_and_pty_aware_exit_guard() {
    let home = isolated_braid_home();
    let project_root = isolated_braid_home();
    let handle = start_local_host(home.path().to_path_buf()).expect("embedded host starts");
    let capabilities = handle.descriptor().capabilities;
    assert!(capabilities.supports_pty, "desktop host must enable PTY");
    assert!(
        capabilities.supports_paginated_diff,
        "desktop host must enable paginated diff"
    );
    assert!(
        capabilities.supports_attachments,
        "desktop host must enable attachments"
    );
    assert_eq!(capabilities.max_attachment_bytes, 10 * 1024 * 1024);

    let endpoint = handle.endpoint();
    let (status, body) = desktop_http(
        &endpoint,
        "POST",
        "/api/projects",
        Some(
            serde_json::json!({
                "name": "desktop-wiring",
                "root_path": project_root.path().to_string_lossy(),
                "default_branch": "main",
            })
            .to_string(),
        ),
    )
    .await;
    assert!(status.contains("200 OK"), "create project: {status} {body}");
    let project: serde_json::Value = serde_json::from_str(body.trim()).expect("project json");
    let project_id = project["project_id"].as_str().expect("project id");
    let (status, body) = desktop_http(
        &endpoint,
        "GET",
        &format!("/api/projects/{project_id}/workspaces"),
        None,
    )
    .await;
    assert!(
        status.contains("200 OK"),
        "workspace listing: {status} {body}"
    );
    let workspaces: serde_json::Value = serde_json::from_str(body.trim()).expect("workspaces json");
    let workspace_id = workspaces["workspaces"][0]["workspace_id"]
        .as_str()
        .expect("workspace id")
        .to_owned();

    let (status, body) = desktop_http(
        &endpoint,
        "POST",
        &format!("/api/workspaces/{workspace_id}/pty"),
        Some(serde_json::json!({ "workspace_id": workspace_id }).to_string()),
    )
    .await;
    assert!(status.contains("200 OK"), "create PTY: {status} {body}");
    let session: serde_json::Value = serde_json::from_str(body.trim()).expect("pty json");
    let session_id = session["session_id"].as_str().expect("session id");

    assert_eq!(
        handle_exit_request(&handle, false, false).await,
        ExitAction::Block,
        "a running PTY must block an unconfirmed exit"
    );
    assert!(!handle.runtime_is_shutdown());

    let (status, body) =
        desktop_http(&endpoint, "DELETE", &format!("/api/pty/{session_id}"), None).await;
    assert!(status.contains("200 OK"), "close PTY: {status} {body}");
    assert_eq!(
        handle_exit_request(&handle, false, true).await,
        ExitAction::Allow,
        "a confirmed exit must tear down the host"
    );
    assert!(handle.runtime_is_shutdown());
    let addr = endpoint.http_url.trim_start_matches("http://").to_owned();
    assert!(
        tokio::net::TcpStream::connect(addr.as_str()).await.is_err(),
        "confirmed shutdown must release the listener and all watchers"
    );
}

type DesktopWs =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn rpc_call(
    stream: &mut DesktopWs,
    id: u64,
    method: &str,
    params: serde_json::Value,
) -> serde_json::Value {
    let request = serde_json::json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": method,
        "params": params,
    });
    stream
        .send(WsMessage::Text(request.to_string().into()))
        .await
        .expect("send rpc frame");
    loop {
        let frame = tokio::time::timeout(Duration::from_secs(10), stream.next())
            .await
            .expect("rpc response")
            .expect("socket open")
            .expect("frame ok");
        let text = match frame {
            WsMessage::Text(text) => text.to_string(),
            WsMessage::Binary(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            _ => continue,
        };
        let value: serde_json::Value = serde_json::from_str(&text).expect("json frame");
        if value.get("id").and_then(serde_json::Value::as_u64) == Some(id) {
            assert!(value.get("error").is_none(), "rpc error: {value}");
            return value
                .get("result")
                .cloned()
                .unwrap_or(serde_json::Value::Null);
        }
    }
}

/// Minimal loopback OpenCode catalog endpoint whose `/api/model` answer flips from a failure to a
/// settled two-model catalog when `ready` is set.
async fn start_controllable_opencode_catalog()
-> (String, Arc<AtomicBool>, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("bind fake opencode server");
    let addr = listener.local_addr().expect("fake server address");
    let ready = Arc::new(AtomicBool::new(false));
    let server_ready = Arc::clone(&ready);
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let ready = Arc::clone(&server_ready);
            tokio::spawn(async move {
                let mut buffer = vec![0u8; 4096];
                let read = stream.read(&mut buffer).await.unwrap_or(0);
                if read == 0 {
                    return;
                }
                let request = String::from_utf8_lossy(&buffer[..read]);
                let path = request
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("/");
                let (status, body) = if path == "/api/model" {
                    if ready.load(Ordering::SeqCst) {
                        (
                            "200 OK",
                            serde_json::json!({
                                "data": [
                                    {
                                        "id": "alpha",
                                        "modelID": "alpha",
                                        "providerID": "gateway",
                                        "name": "Alpha",
                                        "enabled": true,
                                        "variants": [],
                                    },
                                    {
                                        "id": "beta",
                                        "modelID": "beta",
                                        "providerID": "gateway",
                                        "name": "Beta",
                                        "enabled": true,
                                        "variants": [],
                                    },
                                ]
                            })
                            .to_string(),
                        )
                    } else {
                        ("500 Internal Server Error", "{}".to_owned())
                    }
                } else {
                    ("404 Not Found", "{}".to_owned())
                };
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });
    (format!("http://{addr}"), ready, task)
}

#[tokio::test]
async fn embedded_host_broadcasts_providers_updated_when_the_catalog_changes() {
    let home = isolated_braid_home();
    let (url, ready, server_task) = start_controllable_opencode_catalog().await;
    std::fs::write(
        HostConfig::path_in(home.path()),
        format!("opencode_server_url = \"{url}\"\n"),
    )
    .expect("write isolated home config");
    let store: Arc<dyn SecretStore> = Arc::new(secret::mock_store().expect("mock store"));
    let handle = start_local_host_with_secret_store(home.path().to_path_buf(), store)
        .expect("embedded host starts");
    let endpoint = handle.endpoint();

    let (mut stream, _) = connect_ws(&endpoint, "app://braid")
        .await
        .expect("rpc upgrade");
    let _hello = rpc_call(
        &mut stream,
        1,
        "session.hello",
        serde_json::json!({
            "client_name": "desktop-catalog-push",
            "protocol_version": 3,
            "min_compatible_protocol": 3,
        }),
    )
    .await;
    let _global = rpc_call(&mut stream, 2, "global.subscribe", serde_json::json!({})).await;

    ready.store(true, Ordering::SeqCst);
    let request = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "provider_refresh",
        "params": {},
    });
    stream
        .send(WsMessage::Text(request.to_string().into()))
        .await
        .expect("send provider_refresh");

    let deadline = Instant::now() + Duration::from_secs(20);
    let mut refreshed: Option<serde_json::Value> = None;
    let mut broadcast: Option<serde_json::Value> = None;
    while (refreshed.is_none() || broadcast.is_none()) && Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        let frame = tokio::time::timeout(remaining, stream.next())
            .await
            .expect("frame before deadline")
            .expect("socket open")
            .expect("frame ok");
        let text = match frame {
            WsMessage::Text(text) => text.to_string(),
            WsMessage::Binary(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            _ => continue,
        };
        let value: serde_json::Value = serde_json::from_str(&text).expect("json frame");
        if value.get("id").and_then(serde_json::Value::as_u64) == Some(3) {
            refreshed = Some(value["result"].clone());
        }
        if value.get("method") == Some(&serde_json::json!("braid.event"))
            && value.pointer("/event/type") == Some(&serde_json::json!("providers_updated"))
        {
            let has_settled_opencode = value
                .pointer("/event/providers")
                .and_then(serde_json::Value::as_array)
                .is_some_and(|providers| {
                    providers.iter().any(|provider| {
                        provider["provider_id"] == serde_json::json!("opencode")
                            && provider["models"].as_array().is_some_and(|models| {
                                models.iter().any(|model| {
                                    model["model_id"] == serde_json::json!("gateway/alpha")
                                })
                            })
                    })
                });
            if has_settled_opencode {
                broadcast = Some(value);
            }
        }
    }

    let refreshed = refreshed.expect("provider_refresh answer arrives");
    let providers = refreshed["providers"]
        .as_array()
        .expect("provider_refresh result carries providers");
    let opencode = providers
        .iter()
        .find(|provider| provider["provider_id"] == serde_json::json!("opencode"))
        .expect("opencode summary present");
    let models: Vec<&str> = opencode["models"]
        .as_array()
        .expect("opencode models array")
        .iter()
        .filter_map(|model| model["model_id"].as_str())
        .collect();
    assert_eq!(
        models,
        vec!["gateway/alpha", "gateway/beta"],
        "the refresh must return the settled OpenCode catalog"
    );
    assert_eq!(
        opencode["catalog_is_authoritative"],
        serde_json::json!(true)
    );

    let broadcast = broadcast.expect("providers_updated broadcast arrives on the desktop host");
    assert_eq!(
        broadcast["stream_id"],
        serde_json::json!(format!("host:{}", endpoint.host_id)),
        "the push must travel on the host-scoped stream"
    );
    let pushed = broadcast
        .pointer("/event/providers")
        .and_then(serde_json::Value::as_array)
        .expect("providers_updated carries providers");
    let pushed_opencode = pushed
        .iter()
        .find(|provider| provider["provider_id"] == serde_json::json!("opencode"))
        .expect("opencode summary in the push");
    let pushed_models: Vec<&str> = pushed_opencode["models"]
        .as_array()
        .expect("pushed models array")
        .iter()
        .filter_map(|model| model["model_id"].as_str())
        .collect();
    assert_eq!(pushed_models, vec!["gateway/alpha", "gateway/beta"]);

    let _ = stream.close(None).await;
    handle.shutdown().await;
    server_task.abort();
}

// AC-011: the descriptor captured by embedded startup advertises the configured attachment
// ceiling rather than the hardcoded default.
#[tokio::test]
async fn configured_attachment_ceiling_reaches_desktop_descriptor() {
    let home = isolated_braid_home();
    std::fs::write(
        HostConfig::path_in(home.path()),
        "display_name = \"Ceiling Host\"\nmax_attachment_bytes = 2097152\n",
    )
    .expect("write config");
    let handle = start_local_host(home.path().to_path_buf()).expect("embedded host starts");
    let descriptor = handle.descriptor();
    assert_eq!(
        descriptor.capabilities.max_attachment_bytes,
        2 * 1024 * 1024,
        "the captured startup descriptor must carry the configured ceiling: {descriptor:?}"
    );
    handle.shutdown().await;
}

// AC-005: a disk edit in a watched workspace reaches a subscribed desktop thread, and shutdown
// stops the bridge so later edits publish nothing more.
#[tokio::test]
async fn embedded_host_bridges_watcher_to_thread_stream_and_stops_on_shutdown() {
    let repo = tempfile::tempdir().expect("temp git repo");
    let init = std::process::Command::new("git")
        .args(["init", "-q", "-b", "main", "."])
        .current_dir(repo.path())
        .output()
        .expect("git init");
    assert!(
        init.status.success(),
        "git init must succeed: {}",
        String::from_utf8_lossy(&init.stderr)
    );

    let home = isolated_braid_home();
    let store: Arc<dyn SecretStore> = Arc::new(secret::mock_store().expect("mock store"));
    let handle = start_local_host_with_secret_store(home.path().to_path_buf(), store)
        .expect("embedded host starts");
    let endpoint = handle.endpoint();

    let (status, body) = desktop_http(
        &endpoint,
        "POST",
        "/api/projects",
        Some(
            serde_json::json!({
                "name": "desktop-watcher",
                "root_path": repo.path().to_string_lossy(),
                "default_branch": "main",
            })
            .to_string(),
        ),
    )
    .await;
    assert!(status.contains("200 OK"), "create project: {status} {body}");
    let project: serde_json::Value = serde_json::from_str(body.trim()).expect("project json");
    let project_id = project["project_id"].as_str().expect("project id");

    let (mut stream, _) = connect_ws(&endpoint, "app://braid")
        .await
        .expect("rpc upgrade");
    let thread = rpc_call(
        &mut stream,
        1,
        "thread.create",
        serde_json::json!({
            "project_id": project_id,
            "title": "desktop-watcher",
            "provider": "codex",
            "model": "model-a",
            "reasoning_effort": null,
            "permission_mode": "supervised",
            "interaction_mode": "normal",
        }),
    )
    .await;
    let thread_id = thread["data"]["thread_id"]
        .as_str()
        .expect("thread id")
        .to_owned();
    let snapshot = rpc_call(
        &mut stream,
        2,
        "thread.subscribe",
        serde_json::json!({ "thread_id": thread_id, "last_seq": 0 }),
    )
    .await;
    let workspace_id = snapshot["thread"]["workspace_id"]
        .as_str()
        .expect("workspace id")
        .to_owned();

    std::fs::write(repo.path().join("watched.txt"), "changed\n").expect("write watched file");

    let mut saw_change = false;
    let deadline = Instant::now() + Duration::from_secs(6);
    while Instant::now() < deadline {
        let frame = match tokio::time::timeout(Duration::from_millis(500), stream.next()).await {
            Ok(Some(Ok(WsMessage::Text(text)))) => text.to_string(),
            Ok(Some(Ok(WsMessage::Binary(bytes)))) => String::from_utf8_lossy(&bytes).into_owned(),
            _ => continue,
        };
        let value: serde_json::Value = serde_json::from_str(&frame).expect("json frame");
        if value.get("method").and_then(serde_json::Value::as_str) == Some("braid.event")
            && value["event"]["type"] == serde_json::json!("workspace_files_changed")
            && value["event"]["workspace_id"] == serde_json::json!(workspace_id)
            && value["stream_id"]
                .as_str()
                .is_some_and(|id| id.contains(&thread_id))
        {
            saw_change = true;
            break;
        }
    }
    assert!(
        saw_change,
        "a disk edit must publish workspace_files_changed on the subscribed desktop thread"
    );

    handle.shutdown().await;
    assert!(handle.runtime_is_shutdown());
    std::fs::write(repo.path().join("after-shutdown.txt"), "late\n").expect("write after shutdown");

    let mut late_events = 0;
    let deadline = Instant::now() + Duration::from_secs(1);
    while Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(200), stream.next()).await {
            Ok(Some(Ok(WsMessage::Text(text)))) => {
                if let Ok(value) = serde_json::from_str::<serde_json::Value>(&text)
                    && value["event"]["type"] == serde_json::json!("workspace_files_changed")
                {
                    late_events += 1;
                }
            }
            Ok(Some(Ok(WsMessage::Binary(bytes)))) => {
                if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes)
                    && value["event"]["type"] == serde_json::json!("workspace_files_changed")
                {
                    late_events += 1;
                }
            }
            _ => continue,
        }
    }
    assert_eq!(
        late_events, 0,
        "host shutdown must abort the watcher bridge so no later events arrive"
    );
}

// --- Desktop environment probe: native OS/arch plus the shell-free Apple-Silicon flag. ---

#[test]
fn desktop_environment_reports_process_os_arch_and_shell_free_probe() {
    let environment = commands::desktop_environment();
    assert_eq!(environment.os, std::env::consts::OS);
    assert_eq!(environment.arch, std::env::consts::ARCH);
    #[cfg(not(target_os = "macos"))]
    assert!(
        !environment.apple_silicon,
        "only macOS reports Apple Silicon hardware"
    );
    let value = serde_json::to_value(&environment).expect("environment serializes");
    assert_eq!(value["os"], serde_json::json!(std::env::consts::OS));
    assert_eq!(value["arch"], serde_json::json!(std::env::consts::ARCH));
    assert!(value.get("apple_silicon").is_some());
}
