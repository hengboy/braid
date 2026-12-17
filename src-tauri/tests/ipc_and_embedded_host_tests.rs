//! End-to-end checks for the desktop shell's embedded host, configuration and native helpers.

use std::cell::Cell;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use braid_core::HostConfig;
use braid_core::ports::SecretStore;
use braid_desktop_lib::tray::{
    MAX_TRAY_HOSTS, MAX_TRAY_LABEL_CHARS, MAX_TRAY_THREADS, MenuEntry, TrayAction, TrayHost,
    TrayMenuState, TrayThread, about_text, action_for_menu_id, action_reveals_window,
    menu_signature, menu_spec,
};
use braid_desktop_lib::{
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

    let (mut stream, response) = connect_ws(&endpoint, "tauri://localhost")
        .await
        .expect("the tauri origin upgrades");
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
        commands::directory_selection(Some(PathBuf::from("/tmp/braid-project"))),
        Some("/tmp/braid-project".to_owned())
    );
    assert_eq!(commands::directory_selection(None), None);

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

    assert_eq!(commands::tray_badge_text(None), None);
    assert_eq!(commands::tray_badge_text(Some(0)), None);
    assert_eq!(commands::tray_badge_text(Some(3)).as_deref(), Some("3"));

    assert!(commands::open_in_editor("   ", None).is_err());
}

struct EditorFixture {
    _root: tempfile::TempDir,
    allowed_root: PathBuf,
    data_dir: PathBuf,
    directory: PathBuf,
    file: PathBuf,
}

fn editor_fixture() -> EditorFixture {
    let root = tempfile::tempdir().expect("isolated allowed project root");
    let data_dir = root.path().join("data");
    let directory = root.path().join("project");
    std::fs::create_dir_all(&data_dir).expect("isolated data dir");
    std::fs::create_dir_all(&directory).expect("project directory");
    let file = directory.join("notes.txt");
    std::fs::write(&file, "notes\n").expect("project file");
    EditorFixture {
        allowed_root: std::fs::canonicalize(root.path()).expect("canonical allowed root"),
        data_dir: std::fs::canonicalize(&data_dir).expect("canonical data dir"),
        directory: std::fs::canonicalize(&directory).expect("canonical project directory"),
        file: std::fs::canonicalize(&file).expect("canonical project file"),
        _root: root,
    }
}

#[test]
fn editor_launch_spec_rejects_unapproved_editors_and_unsafe_paths() {
    let fixture = editor_fixture();
    let roots = [fixture.allowed_root.clone()];
    // No worktrees checkout exists here, so the data-directory guard grants no exception.
    let worktrees = fixture.data_dir.join("worktrees");
    let valid = fixture.directory.to_string_lossy().into_owned();

    // The helper only builds a spec: rejecting a request cannot have spawned a process.
    for editor in ["/bin/sh", "powershell", "code --eval"] {
        assert!(
            commands::editor_launch_spec(
                &valid,
                Some(editor),
                &roots,
                &fixture.data_dir,
                &worktrees
            )
            .is_err(),
            "unapproved editor {editor:?} must be rejected before any process launch"
        );
    }

    let outside = tempfile::tempdir().expect("path outside the allowed root");
    let missing = fixture.directory.join("missing.txt");
    let unsafe_paths = [
        "-flag".to_owned(),
        "file:///etc/passwd".to_owned(),
        "&calc.exe".to_owned(),
        outside.path().to_string_lossy().into_owned(),
        fixture.data_dir.to_string_lossy().into_owned(),
        missing.to_string_lossy().into_owned(),
    ];
    for path in &unsafe_paths {
        assert!(
            commands::editor_launch_spec(path, None, &roots, &fixture.data_dir, &worktrees)
                .is_err(),
            "unsafe path {path:?} must be rejected before any process launch"
        );
    }
}

#[test]
fn editor_launch_spec_builds_shell_free_platform_command() {
    let fixture = editor_fixture();
    let roots = [fixture.allowed_root.clone()];
    let worktrees = fixture.data_dir.join("worktrees");

    for target in [&fixture.directory, &fixture.file] {
        let canonical = target.to_string_lossy().into_owned();
        for editor in [None, Some("vscode"), Some("cursor"), Some("zed")] {
            let label = format!("{} with {editor:?}", target.display());
            let spec = commands::editor_launch_spec(
                &canonical,
                editor,
                &roots,
                &fixture.data_dir,
                &worktrees,
            )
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
    allowed_root: PathBuf,
    data_dir: PathBuf,
    project_file: PathBuf,
    worktrees_directory: PathBuf,
    worktree_file: PathBuf,
}

fn reveal_fixture() -> RevealFixture {
    let root = tempfile::tempdir().expect("isolated allowed project root");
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
    RevealFixture {
        allowed_root: fs::canonicalize(root.path()).expect("canonical allowed root"),
        data_dir: fs::canonicalize(&data_dir).expect("canonical data dir"),
        project_file: fs::canonicalize(&project_file).expect("canonical project file"),
        worktrees_directory: fs::canonicalize(&worktrees_directory)
            .expect("canonical worktrees directory"),
        worktree_file: fs::canonicalize(&worktree_file).expect("canonical worktree file"),
        _root: root,
    }
}

#[test]
fn reveal_in_file_manager_spec_rejects_unsafe_or_out_of_scope_paths() {
    let fixture = reveal_fixture();
    let roots = [fixture.allowed_root.clone()];
    let outside = tempfile::tempdir().expect("path outside the allowed root");
    let outside_file = outside.path().join("outside.txt");
    fs::write(&outside_file, "outside\n").expect("outside file");
    let outside_file = fs::canonicalize(outside_file).expect("canonical outside file");
    let inside_data = fixture.data_dir.join("secret.txt");
    fs::write(&inside_data, "secret\n").expect("data-dir file");
    let inside_data = fs::canonicalize(&inside_data).expect("canonical data-dir file");
    let missing = fixture.allowed_root.join("missing.txt");
    let relative = PathBuf::from("relative/note.txt");

    for path in [
        missing.as_path(),
        relative.as_path(),
        outside_file.as_path(),
        inside_data.as_path(),
    ] {
        let err = commands::reveal_in_file_manager_spec(
            &path.to_string_lossy(),
            &roots,
            &fixture.data_dir,
            &fixture.worktrees_directory,
        )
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
        let err = commands::reveal_in_file_manager_spec(
            path,
            &roots,
            &fixture.data_dir,
            &fixture.worktrees_directory,
        )
        .expect_err(&format!("unsafe path {path:?} must be rejected"));
        assert!(
            !err.to_lowercase().contains("spawn"),
            "rejection must happen before launch: {err}"
        );
    }
}

#[test]
fn reveal_and_editor_specs_accept_files_inside_the_worktrees_directory() {
    let fixture = reveal_fixture();
    let roots = [fixture.allowed_root.clone()];

    // The worktree checkout sits under the data directory, so the data-dir guard must let it
    // through: both the root itself and a file below it stay openable and revealable.
    for target in [&fixture.worktrees_directory, &fixture.worktree_file] {
        let canonical = target.to_string_lossy().into_owned();
        let (_program, args) = commands::reveal_in_file_manager_spec(
            &canonical,
            &roots,
            &fixture.data_dir,
            &fixture.worktrees_directory,
        )
        .unwrap_or_else(|error| panic!("{} must be revealable: {error}", target.display()));
        assert_eq!(args, vec![canonical.clone()], "reveal passes one path arg");

        let spec = commands::editor_launch_spec(
            &canonical,
            None,
            &roots,
            &fixture.data_dir,
            &fixture.worktrees_directory,
        )
        .unwrap_or_else(|error| panic!("{} must be openable: {error}", target.display()));
        assert_eq!(
            spec.args.last().map(String::as_str),
            Some(canonical.as_str()),
            "editor launch passes the canonical path"
        );
    }

    // A data-dir entry outside the worktrees directory keeps its refusal, so the exception cannot
    // be widened to the database, blobs, logs or credentials next to it.
    let data_sibling = fixture.data_dir.join("braid.sqlite3");
    fs::write(&data_sibling, "db\n").expect("data-dir sibling");
    let data_sibling = fs::canonicalize(&data_sibling).expect("canonical data-dir sibling");
    let err = commands::reveal_in_file_manager_spec(
        &data_sibling.to_string_lossy(),
        &roots,
        &fixture.data_dir,
        &fixture.worktrees_directory,
    )
    .expect_err("a data-dir file outside the worktrees directory must stay rejected");
    assert!(
        err.contains("host data directory"),
        "rejection must name the data-directory guard: {err}"
    );
}

#[test]
fn a_worktrees_directory_that_encloses_the_data_directory_grants_no_exception() {
    let fixture = reveal_fixture();
    let roots = [fixture.allowed_root.clone()];
    // A misconfigured worktrees root above the data directory must not widen the guard into a
    // blanket pass for the database and credentials beside the checkouts.
    let enclosing = fixture.allowed_root.clone();
    let secret = fixture.data_dir.join("secret.txt");
    fs::write(&secret, "secret\n").expect("data-dir file");
    let secret = fs::canonicalize(secret).expect("canonical data-dir file");

    let err = commands::reveal_in_file_manager_spec(
        &secret.to_string_lossy(),
        &roots,
        &fixture.data_dir,
        &enclosing,
    )
    .expect_err("an enclosing worktrees root must not admit a data-dir file");
    assert!(
        err.contains("host data directory"),
        "rejection must name the data-directory guard: {err}"
    );
}

#[test]
fn reveal_in_file_manager_spec_allows_only_browser_sandbox_downloads() {
    let fixture = reveal_fixture();
    let roots = [fixture.allowed_root.clone()];
    let downloads_file = fixture
        .data_dir
        .join("browser-sandbox/session-1/downloads/dl-1/report.pdf");
    fs::create_dir_all(downloads_file.parent().expect("download parent")).expect("downloads dir");
    fs::write(&downloads_file, "download\n").expect("download file");
    let canonical_download = fs::canonicalize(&downloads_file).expect("canonical download");
    let canonical_download_text = canonical_download.to_string_lossy().into_owned();

    let (_program, args) = commands::reveal_in_file_manager_spec(
        &canonical_download_text,
        &roots,
        &fixture.data_dir,
        &fixture.worktrees_directory,
    )
    .expect("quantified browser download must be revealable");
    assert_eq!(args, vec![canonical_download_text.clone()]);
    assert!(
        commands::editor_launch_spec(
            &canonical_download_text,
            None,
            &roots,
            &fixture.data_dir,
            &fixture.worktrees_directory,
        )
        .is_err(),
        "downloads are reveal-only and must never be opened for editing or execution"
    );

    let upload_file = fixture
        .data_dir
        .join("browser-sandbox/session-1/uploads/secret.txt");
    fs::create_dir_all(upload_file.parent().expect("upload parent")).expect("uploads dir");
    fs::write(&upload_file, "upload\n").expect("upload file");
    let canonical_upload = fs::canonicalize(upload_file).expect("canonical upload");
    let err = commands::reveal_in_file_manager_spec(
        &canonical_upload.to_string_lossy(),
        &roots,
        &fixture.data_dir,
        &fixture.worktrees_directory,
    )
    .expect_err("browser upload staging must stay hidden from reveal");
    assert!(
        err.contains("host data directory"),
        "unexpected error: {err}"
    );

    let traversal = downloads_file
        .parent()
        .expect("download parent")
        .join("../uploads/secret.txt");
    let err = commands::reveal_in_file_manager_spec(
        &traversal.to_string_lossy(),
        &roots,
        &fixture.data_dir,
        &fixture.worktrees_directory,
    )
    .expect_err("parent traversal must be rejected before canonicalization");
    assert!(err.contains("without `..`"), "unexpected error: {err}");

    #[cfg(unix)]
    {
        let outside = fixture.data_dir.join("secret.txt");
        fs::write(&outside, "secret\n").expect("outside data-dir file");
        let link = fixture
            .data_dir
            .join("browser-sandbox/session-1/downloads/escape.pdf");
        std::os::unix::fs::symlink(&outside, &link).expect("symlink escape");
        let err = commands::reveal_in_file_manager_spec(
            &link.to_string_lossy(),
            &roots,
            &fixture.data_dir,
            &fixture.worktrees_directory,
        )
        .expect_err("symlink escaping downloads must be rejected");
        assert!(
            err.contains("host data directory"),
            "unexpected error: {err}"
        );
    }
}

#[test]
fn reveal_in_file_manager_spec_builds_shell_free_platform_command() {
    let fixture = reveal_fixture();
    let roots = [fixture.allowed_root.clone()];
    let canonical = fixture.project_file.to_string_lossy().into_owned();
    let (program, args) = commands::reveal_in_file_manager_spec(
        &canonical,
        &roots,
        &fixture.data_dir,
        &fixture.worktrees_directory,
    )
    .expect("canonical in-scope file must be revealable");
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

#[test]
fn desktop_invoke_handler_registers_reveal_in_file_manager() {
    let lib = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/lib.rs");
    let contents = fs::read_to_string(&lib).expect("read src-tauri/src/lib.rs");
    assert!(
        contents.contains("commands::reveal_in_file_manager"),
        "src-tauri/src/lib.rs invoke handler must register reveal_in_file_manager"
    );
}

#[test]
fn desktop_invoke_handler_registers_save_text_file() {
    let lib = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/lib.rs");
    let contents = fs::read_to_string(&lib).expect("read src-tauri/src/lib.rs");
    assert!(
        contents.contains("commands::save_text_file"),
        "src-tauri/src/lib.rs invoke handler must register save_text_file"
    );
}

// --- AC-012 boundary 1: absent config uses defaults and keeps HostKind::LocalEmbedded. ---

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
    assert!(origins.iter().any(|origin| origin == "tauri://localhost"));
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

// --- AC-012 boundary 5: debug origins and build.devUrl. ---

#[test]
fn debug_build_allows_vite_origins_and_config_declares_dev_url() {
    let origins = braid_desktop_lib::allowed_origins();
    assert!(origins.iter().any(|origin| origin == "tauri://localhost"));
    assert!(
        origins
            .iter()
            .any(|origin| origin == "http://tauri.localhost")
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

    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let raw = std::fs::read_to_string(manifest.join("tauri.conf.json")).expect("tauri.conf.json");
    let conf: serde_json::Value = serde_json::from_str(&raw).expect("valid tauri config JSON");
    let dev_url = conf["build"]["devUrl"].as_str();
    assert!(
        matches!(
            dev_url,
            Some("http://localhost:5173" | "http://127.0.0.1:5173")
        ),
        "build.devUrl must point at the Vite dev server, got {dev_url:?}"
    );
}

/// Return the whitespace-separated values of one CSP directive, or an empty slice when absent.
fn csp_tokens<'a>(csp: &'a str, directive: &str) -> Vec<&'a str> {
    csp.split(';')
        .map(str::trim)
        .find(|entry| entry.split_whitespace().next() == Some(directive))
        .map(|entry| entry.split_whitespace().skip(1).collect())
        .unwrap_or_default()
}

#[test]
fn production_csp_is_strict_and_allows_required_desktop_sources() {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let raw = std::fs::read_to_string(manifest.join("tauri.conf.json")).expect("tauri.conf.json");
    let conf: serde_json::Value = serde_json::from_str(&raw).expect("valid tauri config JSON");
    let configured = &conf["app"]["security"]["csp"];
    let csp = configured.as_str().unwrap_or_else(|| {
        panic!("app.security.csp must be a non-null string, got {configured:?}")
    });
    assert!(!csp.trim().is_empty(), "production CSP must not be empty");

    let default_src = csp_tokens(csp, "default-src");
    assert!(
        default_src.contains(&"'self'"),
        "default-src must permit 'self': {csp}"
    );

    let script_src = csp_tokens(csp, "script-src");
    assert!(
        script_src.contains(&"'self'"),
        "script-src must permit 'self': {csp}"
    );
    assert!(
        !script_src
            .iter()
            .any(|token| token.contains("unsafe-inline") || token.contains("unsafe-eval")),
        "script-src must not allow unsafe-inline or unsafe-eval: {csp}"
    );

    assert!(
        csp_tokens(csp, "object-src").contains(&"'none'"),
        "object-src must be 'none': {csp}"
    );
    assert!(
        csp_tokens(csp, "base-uri").contains(&"'none'"),
        "base-uri must be 'none': {csp}"
    );

    let connect_src = csp_tokens(csp, "connect-src");
    for source in [
        "'self'",
        "ipc:",
        "http://ipc.localhost",
        "http:",
        "https:",
        "ws:",
        "wss:",
    ] {
        assert!(
            connect_src.contains(&source),
            "connect-src must permit {source}: {csp}"
        );
    }

    let img_src = csp_tokens(csp, "img-src");
    for source in ["'self'", "data:", "blob:"] {
        assert!(
            img_src.contains(&source),
            "img-src must permit {source}: {csp}"
        );
    }
    let font_src = csp_tokens(csp, "font-src");
    for source in ["'self'", "data:"] {
        assert!(
            font_src.contains(&source),
            "font-src must permit {source}: {csp}"
        );
    }
    let style_src = csp_tokens(csp, "style-src");
    for source in ["'self'", "'unsafe-inline'"] {
        assert!(
            style_src.contains(&source),
            "style-src must permit {source}: {csp}"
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

// The busy-exit confirmation is injected as a predicate so no native prompt is shown and each
// prompt can be counted. Window close no longer exits, so only the application exit guard uses it.
fn scripted_confirm<'a>(prompts: &'a Cell<usize>, answers: &'a [bool]) -> impl Fn() -> bool + 'a {
    move || {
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
async fn idle_exit_skips_prompting_and_shuts_down_cleanly() {
    let home = isolated_braid_home();
    let handle = start_local_host(home.path().to_path_buf()).expect("host for an idle exit");
    let addr = handle
        .endpoint()
        .http_url
        .trim_start_matches("http://")
        .to_owned();
    let prompts = Cell::new(0);
    // A `false` answer would block the exit if the helper prompted while idle.
    let confirm = scripted_confirm(&prompts, &[false, false]);

    assert_eq!(
        handle_exit_event(&handle, false, &confirm).await,
        ExitAction::Allow,
        "an idle exit must be allowed"
    );
    assert_eq!(
        prompts.get(),
        0,
        "an idle exit must never invoke the confirmation dialog"
    );
    assert!(handle.runtime_is_shutdown());
    assert!(tokio::net::TcpStream::connect(addr.as_str()).await.is_err());
}

// --- AC-012 boundary 7: tray badge/tooltip mapping for zero, small and large counts. ---

#[test]
fn tray_badge_maps_counts_to_badge_and_tooltip_without_panics() {
    let (badge, tooltip) = commands::tray_badge(None);
    assert_eq!(badge, None);
    assert!(!tooltip.is_empty(), "an absent count still needs a tooltip");

    let (badge, tooltip) = commands::tray_badge(Some(0));
    assert_eq!(badge, None);
    assert!(!tooltip.is_empty(), "a zero count still needs a tooltip");

    let (badge, tooltip) = commands::tray_badge(Some(3));
    assert_eq!(badge.as_deref(), Some("3"));
    assert!(tooltip.contains('3'));

    let (badge, tooltip) = commands::tray_badge(Some(u32::MAX));
    assert_eq!(badge.as_deref(), Some("4294967295"));
    assert!(tooltip.contains("4294967295"));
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

async fn get_health(endpoint: &LocalHostEndpoint) -> String {
    let addr = endpoint.http_url.trim_start_matches("http://");
    let mut stream = tokio::net::TcpStream::connect(addr)
        .await
        .expect("connect to the health endpoint");
    let request = format!(
        "GET /api/health HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {}\r\nConnection: close\r\n\r\n",
        endpoint.session_token
    );
    stream
        .write_all(request.as_bytes())
        .await
        .expect("write health request");
    let mut response = String::new();
    stream
        .read_to_string(&mut response)
        .await
        .expect("read health response");
    response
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

async fn desktop_http(
    endpoint: &LocalHostEndpoint,
    method: &str,
    path: &str,
    body: Option<String>,
) -> (String, String) {
    let addr = endpoint.http_url.trim_start_matches("http://");
    let mut stream = tokio::net::TcpStream::connect(addr)
        .await
        .expect("connect to embedded host");
    let payload = body.unwrap_or_default();
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
        endpoint.session_token,
        payload.len()
    );
    stream
        .write_all(request.as_bytes())
        .await
        .expect("write embedded host request");
    let mut response = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut response))
        .await
        .expect("embedded host responds promptly")
        .expect("read response");
    let response = String::from_utf8_lossy(&response).into_owned();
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

/// Same request as `desktop_http`, retaining the full response so header checks are possible.
async fn desktop_http_raw(
    endpoint: &LocalHostEndpoint,
    method: &str,
    path: &str,
    body: Option<String>,
) -> String {
    let addr = endpoint.http_url.trim_start_matches("http://");
    let mut stream = tokio::net::TcpStream::connect(addr)
        .await
        .expect("connect to embedded host");
    let payload = body.unwrap_or_default();
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
        endpoint.session_token,
        payload.len()
    );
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

/// AC-012/AC-018: the embedded host wires the federation registry, sandbox and diagnostics export
/// into its authenticated surfaces and advertises the matching capabilities over `session.hello`.
#[tokio::test]
async fn embedded_host_wires_federation_sandbox_diagnostics_and_capabilities() {
    fn record(gaps: &mut Vec<String>, ok: bool, label: String) {
        if !ok {
            gaps.push(label);
        }
    }

    let home = isolated_braid_home();
    let home_root = std::fs::canonicalize(home.path())
        .expect("canonical home")
        .to_string_lossy()
        .into_owned();
    std::fs::write(
        HostConfig::path_in(home.path()),
        format!(
            "allowed_project_roots = [\"{home_root}\"]\n\
             # server password SENSITIVE_CONFIG_PASSWORD\n"
        ),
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
        let has_root = value
            .get("roots")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|roots| {
                roots
                    .iter()
                    .any(|root| root.as_str() == Some(home_root.as_str()))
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

    let (mut stream, _) = connect_ws(&endpoint, "tauri://localhost")
        .await
        .expect("rpc upgrade");
    let hello = rpc_call(
        &mut stream,
        1,
        "session.hello",
        serde_json::json!({
            "client_name": "desktop-federated-wiring",
            "protocol_version": 1,
            "min_compatible_protocol": 1,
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
    let allowed_root = std::fs::canonicalize(project_root.path()).expect("canonical project root");
    std::fs::write(
        HostConfig::path_in(home.path()),
        format!(
            "allowed_project_roots = [\"{}\"]\n",
            allowed_root.to_string_lossy()
        ),
    )
    .expect("write isolated home config");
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

    let (mut stream, _) = connect_ws(&endpoint, "tauri://localhost")
        .await
        .expect("rpc upgrade");
    let _hello = rpc_call(
        &mut stream,
        1,
        "session.hello",
        serde_json::json!({
            "client_name": "desktop-catalog-push",
            "protocol_version": 1,
            "min_compatible_protocol": 1,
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
    let allowed_root = std::fs::canonicalize(repo.path()).expect("canonical project root");
    std::fs::write(
        HostConfig::path_in(home.path()),
        format!(
            "allowed_project_roots = [\"{}\"]\n",
            allowed_root.to_string_lossy()
        ),
    )
    .expect("write isolated home config");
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

    let (mut stream, _) = connect_ws(&endpoint, "tauri://localhost")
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

// --- Native status-menu model: bounded state, exact menu structure and safe action ids. ---

fn menu_item(entry: &MenuEntry) -> Option<(&str, &str, bool)> {
    match entry {
        MenuEntry::Item { id, label, enabled } => Some((id.as_str(), label.as_str(), *enabled)),
        _ => None,
    }
}

fn menu_check(entry: &MenuEntry) -> Option<(&str, &str, bool, bool)> {
    match entry {
        MenuEntry::Check {
            id,
            label,
            enabled,
            checked,
        } => Some((id.as_str(), label.as_str(), *enabled, *checked)),
        _ => None,
    }
}

fn menu_submenu(entry: &MenuEntry) -> Option<(&str, &[MenuEntry])> {
    match entry {
        MenuEntry::Submenu { label, entries, .. } => Some((label.as_str(), entries)),
        _ => None,
    }
}

fn menu_label(entry: &MenuEntry) -> String {
    match entry {
        MenuEntry::Item { label, .. } | MenuEntry::Check { label, .. } => format!("item:{label}"),
        MenuEntry::Submenu { label, .. } => format!("submenu:{label}"),
        MenuEntry::Separator => "separator".to_owned(),
    }
}

#[test]
fn tray_menu_model_clamps_hosts_threads_and_truncates_labels() {
    let long = "x".repeat(200);
    let host_values: Vec<serde_json::Value> = (0..15)
        .map(|index| {
            serde_json::json!({
                "hostId": format!("host-{index}"),
                "displayName": format!("{long}-host-{index}"),
                "active": index == 0,
                "enabled": true,
                "pendingApprovals": index,
            })
        })
        .collect();
    let thread_values: Vec<serde_json::Value> = (0..10)
        .map(|index| {
            serde_json::json!({
                "hostId": "host-0",
                "projectId": format!("project-{index}"),
                "threadId": format!("thread-{index}"),
                "title": if index == 0 { long.clone() } else { format!("title-{index}") },
                "projectName": format!("name-{index}"),
            })
        })
        .collect();
    let raw = serde_json::json!({
        "totalPendingApprovals": 42,
        "hosts": host_values,
        "recentThreads": thread_values,
        "sessionToken": "credential-that-must-be-ignored",
    });

    // A session token is an unexpected field: successful parsing proves it is ignored.
    let state: TrayMenuState = serde_json::from_value(raw).expect("unknown fields are ignored");
    let bounded = state.bounded();

    assert_eq!(bounded.hosts.len(), MAX_TRAY_HOSTS);
    assert_eq!(bounded.recent_threads.len(), MAX_TRAY_THREADS);
    assert_eq!(
        bounded.total_pending_approvals, 42,
        "unrelated fields stay unchanged"
    );

    for host in &bounded.hosts {
        assert!(
            host.display_name.chars().count() <= MAX_TRAY_LABEL_CHARS,
            "host label exceeds {MAX_TRAY_LABEL_CHARS} scalars: {:?}",
            host.display_name
        );
    }
    for thread in &bounded.recent_threads {
        assert!(
            thread.title.chars().count() <= MAX_TRAY_LABEL_CHARS,
            "thread title exceeds {MAX_TRAY_LABEL_CHARS} scalars: {:?}",
            thread.title
        );
        assert!(
            thread.project_name.chars().count() <= MAX_TRAY_LABEL_CHARS,
            "project label exceeds {MAX_TRAY_LABEL_CHARS} scalars: {:?}",
            thread.project_name
        );
    }

    assert!(
        bounded.hosts[0].display_name.ends_with('…'),
        "an overlong host label is truncated with the ellipsis"
    );
    let long_title = &bounded.recent_threads[0].title;
    assert_eq!(
        long_title.chars().count(),
        MAX_TRAY_LABEL_CHARS,
        "a 200-scalar title is clamped to exactly the label budget"
    );
    assert!(
        long_title.ends_with('…'),
        "a truncated title ends with the ellipsis, got {long_title:?}"
    );
    assert_eq!(
        long_title
            .chars()
            .take(MAX_TRAY_LABEL_CHARS - 1)
            .collect::<String>(),
        long.chars()
            .take(MAX_TRAY_LABEL_CHARS - 1)
            .collect::<String>(),
        "truncation keeps the first 59 scalars"
    );
}

#[test]
fn tray_menu_spec_names_every_v1_action_and_host_count() {
    let state = TrayMenuState {
        total_pending_approvals: 2,
        hosts: vec![
            TrayHost {
                host_id: "macbook".to_owned(),
                display_name: "MacBook".to_owned(),
                active: true,
                enabled: true,
                pending_approvals: 1,
            },
            TrayHost {
                host_id: "studio".to_owned(),
                display_name: "Studio".to_owned(),
                active: false,
                enabled: true,
                pending_approvals: 1,
            },
            TrayHost {
                host_id: "legacy".to_owned(),
                display_name: "Legacy".to_owned(),
                active: false,
                enabled: false,
                pending_approvals: 0,
            },
        ],
        recent_threads: vec![
            TrayThread {
                host_id: "macbook".to_owned(),
                project_id: "project-1".to_owned(),
                thread_id: "thread-1".to_owned(),
                title: "Fix the tray menu".to_owned(),
                project_name: "Braid".to_owned(),
            },
            TrayThread {
                host_id: "studio".to_owned(),
                project_id: "project-2".to_owned(),
                thread_id: "thread-2".to_owned(),
                title: "Review the pull request".to_owned(),
                project_name: "API".to_owned(),
            },
        ],
    };

    let spec = menu_spec(&state);
    assert_eq!(
        spec.header, "MacBook",
        "the active host names the menu header"
    );
    let top_level: Vec<String> = spec.entries.iter().map(menu_label).collect();
    assert_eq!(
        top_level,
        vec![
            "item:MacBook",
            "item:Open Braid",
            "submenu:Hosts",
            "submenu:Recent Threads",
            "item:Settings…",
            "item:About Braid",
            "separator",
            "item:Quit Braid",
        ],
        "the v1 menu keeps its exact order and labels"
    );

    let (id, _, enabled) = menu_item(&spec.entries[0]).expect("header item");
    assert_eq!(id, "header");
    assert!(!enabled, "the header item is informational and disabled");
    let (id, label, enabled) = menu_item(&spec.entries[1]).expect("open item");
    assert_eq!(id, "open");
    assert_eq!(label, "Open Braid");
    assert!(enabled);

    let (_, hosts) = menu_submenu(&spec.entries[2]).expect("hosts submenu");
    assert_eq!(
        hosts.len(),
        5,
        "three host checks, a separator and Add Remote Host"
    );
    let (id, label, enabled, checked) = menu_check(&hosts[0]).expect("macbook check");
    assert_eq!(id, "host:macbook");
    assert_eq!(label, "MacBook");
    assert!(enabled);
    assert!(checked, "the active host carries the check mark");
    let (id, label, enabled, checked) = menu_check(&hosts[1]).expect("studio check");
    assert_eq!(id, "host:studio");
    assert_eq!(label, "Studio");
    assert!(enabled);
    assert!(!checked);
    let (id, label, enabled, checked) = menu_check(&hosts[2]).expect("legacy check");
    assert_eq!(id, "host:legacy");
    assert_eq!(label, "Legacy");
    assert!(!enabled, "a failed peer is not selectable");
    assert!(!checked);
    assert!(matches!(&hosts[3], MenuEntry::Separator));
    let (id, label, enabled) = menu_item(&hosts[4]).expect("add remote host item");
    assert_eq!(id, "hosts:add");
    assert_eq!(label, "Add Remote Host…");
    assert!(enabled);

    let (_, threads) = menu_submenu(&spec.entries[3]).expect("recent threads submenu");
    assert_eq!(threads.len(), 2, "every recent thread gets its own row");
    let (id, label, _) = menu_item(&threads[0]).expect("first thread row");
    assert_eq!(id, "thread:macbook:project-1:thread-1");
    assert_eq!(label, "Braid — Fix the tray menu");
    let (id, label, _) = menu_item(&threads[1]).expect("second thread row");
    assert_eq!(id, "thread:studio:project-2:thread-2");
    assert_eq!(label, "API — Review the pull request");

    let (id, label, _) = menu_item(&spec.entries[4]).expect("settings item");
    assert_eq!(id, "settings");
    assert_eq!(label, "Settings…");
    let (id, label, _) = menu_item(&spec.entries[5]).expect("about item");
    assert_eq!(id, "about");
    assert_eq!(label, "About Braid");
    let (id, label, _) = menu_item(&spec.entries[7]).expect("quit item");
    assert_eq!(id, "quit");
    assert_eq!(label, "Quit Braid");
}

#[test]
fn tray_menu_spec_keeps_empty_state_well_formed() {
    let spec = menu_spec(&TrayMenuState::default());

    assert_eq!(
        spec.header, "Braid",
        "no active host falls back to the app name"
    );
    let top_level: Vec<String> = spec.entries.iter().map(menu_label).collect();
    assert_eq!(
        top_level,
        vec![
            "item:Braid",
            "item:Open Braid",
            "submenu:Hosts",
            "submenu:Recent Threads",
            "item:Settings…",
            "item:About Braid",
            "separator",
            "item:Quit Braid",
        ]
    );

    let (_, hosts) = menu_submenu(&spec.entries[2]).expect("hosts submenu");
    assert_eq!(
        hosts.len(),
        2,
        "no host checks, only a separator and Add Remote Host"
    );
    assert!(matches!(&hosts[0], MenuEntry::Separator));
    let (id, label, enabled) = menu_item(&hosts[1]).expect("add remote host item");
    assert_eq!(id, "hosts:add");
    assert_eq!(label, "Add Remote Host…");
    assert!(enabled, "an empty host list still offers to add a peer");

    let (_, threads) = menu_submenu(&spec.entries[3]).expect("recent threads submenu");
    assert_eq!(threads.len(), 1, "an empty list shows one placeholder");
    let (id, label, enabled) = menu_item(&threads[0]).expect("recent-none item");
    assert_eq!(id, "recent:none");
    assert_eq!(label, "No recent threads");
    assert!(!enabled);
}

#[test]
fn tray_action_ids_round_trip_and_unknown_ids_are_ignored() {
    fn parsed(id: &str) -> Option<serde_json::Value> {
        action_for_menu_id(id)
            .map(|action| serde_json::to_value(action).expect("tray action serializes"))
    }

    for (id, expected) in [
        ("open", serde_json::json!({"kind": "open"})),
        (
            "host:host-1",
            serde_json::json!({"kind": "host", "hostId": "host-1"}),
        ),
        ("hosts:add", serde_json::json!({"kind": "add_host"})),
        (
            "thread:host-1:project-2:thread-3",
            serde_json::json!({
                "kind": "thread",
                "hostId": "host-1",
                "projectId": "project-2",
                "threadId": "thread-3",
            }),
        ),
        ("settings", serde_json::json!({"kind": "settings"})),
        ("about", serde_json::json!({"kind": "about"})),
        ("quit", serde_json::json!({"kind": "quit"})),
    ] {
        assert_eq!(parsed(id), Some(expected), "menu id {id:?} must round-trip");
    }

    // Serialized shape is asserted from the enum directly, independent of the parser.
    let thread = TrayAction::Thread {
        host_id: "host-1".to_owned(),
        project_id: "project-2".to_owned(),
        thread_id: "thread-3".to_owned(),
    };
    assert_eq!(
        serde_json::to_value(&thread).expect("serialize Thread"),
        serde_json::json!({
            "kind": "thread",
            "hostId": "host-1",
            "projectId": "project-2",
            "threadId": "thread-3",
        })
    );

    for unknown in [
        "",
        "unknown",
        "header",
        "open:extra",
        "approvals:inbox",
        "approvals:host:host-1",
        "approvals:",
        "approvals:host:",
        "approvals:host:host-1:extra",
        "host:",
        "hosts:",
        "thread:host-1:project-2",
        "thread:host-1:project-2:thread-3:extra",
        "thread::project-2:thread-3",
        "thread:host-1::thread-3",
        "thread:host-1:project-2:",
        "host:bad host",
        "host:bad/host",
        "host:bad.host",
        "host:ünicode",
        "HOST:host-1",
        "quit ",
    ] {
        assert_eq!(
            parsed(unknown),
            None,
            "unknown id {unknown:?} must be ignored"
        );
    }
}

fn signature_state(
    pending: u32,
    host_enabled: bool,
    title: &str,
    extra_hosts: usize,
) -> TrayMenuState {
    let mut hosts = vec![TrayHost {
        host_id: "host-1".to_owned(),
        display_name: "MacBook".to_owned(),
        active: true,
        enabled: host_enabled,
        pending_approvals: pending,
    }];
    for index in 0..extra_hosts {
        hosts.push(TrayHost {
            host_id: format!("extra-{index}"),
            display_name: format!("Extra {index}"),
            active: false,
            enabled: true,
            pending_approvals: 0,
        });
    }
    TrayMenuState {
        total_pending_approvals: pending,
        hosts,
        recent_threads: vec![TrayThread {
            host_id: "host-1".to_owned(),
            project_id: "project-1".to_owned(),
            thread_id: "thread-1".to_owned(),
            title: title.to_owned(),
            project_name: "Braid".to_owned(),
        }],
    }
}

#[test]
fn tray_menu_signature_changes_only_with_material_state() {
    let baseline = menu_signature(&signature_state(2, true, "Original title", 13).bounded());
    assert_eq!(
        menu_signature(&signature_state(2, true, "Original title", 13).bounded()),
        baseline,
        "equal states share a signature"
    );

    assert_ne!(
        menu_signature(&signature_state(3, true, "Original title", 13).bounded()),
        baseline,
        "a changed pending count changes the signature"
    );
    assert_ne!(
        menu_signature(&signature_state(2, false, "Original title", 13).bounded()),
        baseline,
        "a changed host field changes the signature"
    );
    assert_ne!(
        menu_signature(&signature_state(2, true, "A different title", 13).bounded()),
        baseline,
        "a changed thread title changes the signature"
    );

    // A 13-host and a 14-host model differ only past the clamp and both reduce to the same 12.
    assert_eq!(
        menu_signature(&signature_state(2, true, "Original title", 12).bounded()),
        baseline,
        "hosts past the clamp must not trigger a native rebuild"
    );
}

#[test]
fn tray_about_text_names_version_protocol_and_host() {
    let text = about_text("0.1.0", 9, "MacBook", "host-abc");
    assert!(
        text.contains("0.1.0"),
        "about text names the app version: {text}"
    );
    assert!(
        text.contains('9'),
        "about text names the protocol number: {text}"
    );
    assert!(
        text.contains("MacBook"),
        "about text names the host display name: {text}"
    );
    assert!(
        text.contains("host-abc"),
        "about text names the host identity: {text}"
    );
}

#[test]
fn tray_forwarded_actions_reveal_the_window() {
    for action in [
        TrayAction::Host {
            host_id: "peer".into(),
        },
        TrayAction::AddHost,
        TrayAction::Thread {
            host_id: "host-1".into(),
            project_id: "project-2".into(),
            thread_id: "thread-3".into(),
        },
        TrayAction::Settings,
    ] {
        assert!(
            action_reveals_window(&action),
            "a forwarded action must bring the hidden window to the front: {action:?}"
        );
    }

    for action in [TrayAction::Open, TrayAction::About, TrayAction::Quit] {
        assert!(
            !action_reveals_window(&action),
            "a natively handled action must not take the forwarded reveal path: {action:?}"
        );
    }
}

// --- Desktop updater capability and environment probe (desktop-update error boundaries). ---

fn desktop_shell_source() -> String {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    fs::read_to_string(manifest.join("src/lib.rs")).expect("read src-tauri/src/lib.rs")
}

fn desktop_commands_source() -> String {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    fs::read_to_string(manifest.join("src/commands/mod.rs"))
        .expect("read src-tauri/src/commands/mod.rs")
}

/// Whether any occurrence of `needle` has all `required` tokens within `radius` characters.
fn any_window_contains(source: &str, needle: &str, radius: usize, required: &[&str]) -> bool {
    let mut from = 0;
    while let Some(relative) = source[from..].find(needle) {
        let at = from + relative;
        let start = at.saturating_sub(radius);
        let end = (at + needle.len() + radius).min(source.len());
        let window = &source[start..end];
        if required.iter().all(|token| window.contains(token)) {
            return true;
        }
        from = at + needle.len();
    }
    false
}

#[test]
fn desktop_environment_command_reports_native_os_arch_and_shell_free_apple_silicon() {
    let source = format!("{}\n{}", desktop_commands_source(), desktop_shell_source());

    assert!(
        any_window_contains(
            &source,
            "fn desktop_environment",
            400,
            &["#[tauri::command]"]
        ),
        "desktop_environment must be exposed as a Tauri command in the desktop shell source"
    );
    assert!(
        source.contains("std::env::consts::OS") && source.contains("std::env::consts::ARCH"),
        "the probe must report the process OS and architecture constants"
    );
    assert!(
        source.contains("Serialize") && source.contains("apple_silicon"),
        "the returned environment must be serializable with os, arch and apple_silicon"
    );
    assert!(
        source.contains("sysctl"),
        "on macOS the Apple-Silicon flag must come from a direct sysctl read"
    );
    assert!(
        any_window_contains(&source, "apple_silicon", 600, &["macos", "false"]),
        "non-macOS builds must report apple_silicon = false without a hardware probe"
    );

    for shell in [
        "Command::new(\"sh\")",
        "Command::new(\"/bin/sh\")",
        "Command::new(\"bash\")",
        "Command::new(\"/bin/bash\")",
        "Command::new(\"cmd\")",
        "Command::new(\"cmd.exe\")",
        "\"/C\"",
        "powershell",
    ] {
        assert!(
            !source.contains(shell),
            "the environment probe must never invoke a shell: {shell}"
        );
    }
}

#[test]
fn desktop_invoke_handler_registers_desktop_environment() {
    let lib = desktop_shell_source();
    assert!(
        lib.contains("commands::desktop_environment"),
        "src-tauri/src/lib.rs invoke handler must register commands::desktop_environment"
    );
}

#[test]
fn desktop_shell_registers_updater_and_process_plugins() {
    let lib = desktop_shell_source();
    for plugin in [
        "tauri_plugin_notification",
        "tauri_plugin_updater",
        "tauri_plugin_process",
    ] {
        assert!(
            lib.contains(plugin),
            "src-tauri/src/lib.rs must register the {plugin} Tauri plugin"
        );
    }
}

#[test]
fn desktop_capabilities_grant_updater_default_and_process_restart() {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let raw = fs::read_to_string(manifest.join("capabilities/default.json"))
        .expect("read src-tauri/capabilities/default.json");
    let capabilities: serde_json::Value =
        serde_json::from_str(&raw).expect("valid capabilities/default.json JSON");
    let permissions = capabilities["permissions"]
        .as_array()
        .expect("capabilities.permissions must be an array");
    for permission in [
        "notification:default",
        "updater:default",
        "process:allow-restart",
        "core:window:allow-start-dragging",
    ] {
        assert!(
            permissions
                .iter()
                .any(|entry| entry.as_str() == Some(permission)),
            "capabilities/default.json must grant {permission}"
        );
    }
}

#[test]
fn updater_example_config_is_release_ready_and_committed_config_stays_clean() {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let raw = fs::read_to_string(manifest.join("tauri.updater.example.json"))
        .unwrap_or_else(|error| panic!("src-tauri/tauri.updater.example.json must exist: {error}"));
    let example: serde_json::Value =
        serde_json::from_str(&raw).expect("tauri.updater.example.json must be valid JSON");

    let endpoints = example["plugins"]["updater"]["endpoints"]
        .as_array()
        .expect("plugins.updater.endpoints must be an array");
    assert!(
        endpoints
            .iter()
            .any(|url| url.as_str().is_some_and(|url| !url.trim().is_empty())),
        "the example must declare at least one non-empty release endpoint"
    );
    let pubkey = example["plugins"]["updater"]["pubkey"]
        .as_str()
        .expect("plugins.updater.pubkey must be a string");
    assert!(
        !pubkey.trim().is_empty(),
        "the example pubkey must not be empty"
    );
    assert_eq!(
        example["bundle"]["createUpdaterArtifacts"],
        serde_json::json!(true),
        "the example must enable signed updater artifacts"
    );

    let committed_raw = fs::read_to_string(manifest.join("tauri.conf.json"))
        .expect("read src-tauri/tauri.conf.json");
    let committed: serde_json::Value =
        serde_json::from_str(&committed_raw).expect("valid tauri.conf.json JSON");
    let updater = &committed["plugins"]["updater"];
    assert!(
        updater
            .get("pubkey")
            .and_then(serde_json::Value::as_str)
            .is_none_or(str::is_empty),
        "the committed config must not carry a production updater pubkey"
    );
    assert!(
        updater
            .get("endpoints")
            .and_then(serde_json::Value::as_array)
            .is_none_or(|urls| urls
                .iter()
                .all(|url| url.as_str().is_none_or(str::is_empty))),
        "the committed config must not carry a production updater endpoint"
    );
}
