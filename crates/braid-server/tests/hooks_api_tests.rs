//! Integration coverage for the local hook configuration API and hot reload boundary.
//!
//! The routes share the existing `/api` authentication, Origin/CSRF and host-kind rules. Writes
//! (`PUT /api/hooks` and `POST /api/hooks/reload`) are limited to `HostKind::LocalEmbedded`; reads
//! (`GET /api/hooks`) stay available to every authenticated client. Every candidate is validated
//! fail-closed before the single `hooks.toml` file is replaced and the shared runtime registry is
//! swapped, so failures keep both the old file and the old active specs.

use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, to_bytes};
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode};
use braid_core::auth::{PairingStore, TokenService};
use braid_core::blob_store::BlobStore;
use braid_core::host_identity::HostIdentity;
use braid_core::runtime::hooks::parse_hooks;
use braid_core::runtime::{Runtime, RuntimeConfig, RuntimeHandle, RuntimePorts};
use braid_core::storage::{Storage, StorageConfig};
use braid_core::testing::{MockProvider, MockRegistry};
use braid_protocol::host::HostKind;
use braid_server::{ServerCollaborators, ServerConfig, ServerState, StaticAssets, build_router};
use serde_json::{Value, json};
use tempfile::TempDir;
use tower::ServiceExt;

const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

/// Minimal embedded bundle so the static fallback is active in every rig.
struct EmbeddedIndex;

impl StaticAssets for EmbeddedIndex {
    fn get(&self, path: &str) -> Option<(&'static [u8], &'static str)> {
        (path == "index.html")
            .then_some((b"<!doctype html><html>spa</html>".as_slice(), "text/html"))
    }
}

struct Rig {
    dir: TempDir,
    router: axum::Router,
    runtime: RuntimeHandle,
}

fn old_doc() -> String {
    format!(
        "[[hooks]]\nid = \"old\"\nevent = \"changes.committed\"\ncommand = \"/bin/sh\"\n\
         args = [\"-c\", \"printf ran > {}\"]\ncwd = \"host\"\ntimeout_secs = 5\n",
        "old.marker"
    )
}

fn new_doc() -> String {
    format!(
        "[[hooks]]\nid = \"new\"\nevent = \"changes.committed\"\ncommand = \"/bin/sh\"\n\
         args = [\"-c\", \"printf ran > {}\"]\ncwd = \"host\"\ntimeout_secs = 5\n",
        "new.marker"
    )
}

fn storage_config(dir: &Path) -> StorageConfig {
    StorageConfig {
        data_dir: dir.to_path_buf(),
        read_timeout: Duration::from_secs(5),
        receipt_ttl: Duration::from_secs(7 * 24 * 60 * 60),
    }
}

async fn rig_with(host_kind: HostKind, hooks_doc: Option<&str>) -> Rig {
    let dir = TempDir::new().expect("temp dir");
    let hooks_path = dir.path().join("hooks.toml");
    let specs = match hooks_doc {
        Some(doc) => {
            std::fs::write(&hooks_path, doc).expect("write hooks.toml");
            parse_hooks(doc, &hooks_path).expect("initial hooks document")
        }
        None => Vec::new(),
    };
    let storage = Storage::open(storage_config(dir.path()))
        .await
        .expect("storage opens");
    let tokens = TokenService::with_memory_token(storage.clone(), TOKEN);
    let pairing = PairingStore::new(dir.path().join("pairing_codes.json"));
    let blobs = BlobStore::new(dir.path().join("blobs"));
    let identity = HostIdentity::load_or_create(&dir.path().join("host.json")).expect("identity");
    let provider = Arc::new(MockProvider::new("codex", Default::default()));
    let providers: Arc<dyn braid_core::ports::ProviderRegistry> =
        Arc::new(MockRegistry::new(vec![provider]));
    let runtime = Runtime::spawn(
        storage.clone(),
        providers.clone(),
        blobs.clone(),
        RuntimeConfig {
            hooks: specs,
            data_dir: dir.path().to_path_buf(),
            host_id: Some("hooks-api-test".to_owned()),
            outbox_poll_interval: Duration::from_millis(10),
            ..RuntimeConfig::default()
        },
    )
    .await
    .expect("runtime spawns");
    let collaborators = ServerCollaborators {
        ports: RuntimePorts::default(),
        data_dir: dir.path().to_path_buf(),
        embedded_web: Some(Arc::new(EmbeddedIndex)),
        ..ServerCollaborators::default()
    };
    let state = ServerState::with_collaborators(
        storage,
        tokens,
        pairing,
        blobs,
        runtime.clone(),
        providers,
        identity,
        ServerConfig {
            bind: "127.0.0.1:0".parse().expect("loopback"),
            web_dist: None,
            allowed_origins: Vec::new(),
            allow_non_loopback: false,
            pairing_required: false,
            host_kind,
            ws_delta_coalesce_ms: 10,
        },
        collaborators,
    );
    Rig {
        dir,
        router: build_router(state),
        runtime,
    }
}

fn with_connect(mut request: Request<Body>) -> Request<Body> {
    request
        .extensions_mut()
        .insert(ConnectInfo::<SocketAddr>(SocketAddr::from((
            [127, 0, 0, 1],
            51_515,
        ))));
    request
}

fn bearer_request(
    method: &str,
    path: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> Request<Body> {
    let mut builder = Request::builder().method(method).uri(path);
    if let Some(token) = token {
        builder = builder.header("authorization", format!("Bearer {token}"));
    }
    let body = match body {
        Some(value) => {
            builder = builder.header("content-type", "application/json");
            Body::from(value.to_string())
        }
        None => Body::empty(),
    };
    with_connect(builder.body(body).expect("request"))
}

fn cookie_request(
    method: &str,
    path: &str,
    origin: Option<&str>,
    sec_fetch_site: Option<&str>,
    body: Option<Value>,
) -> Request<Body> {
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header("host", "localhost:7420")
        .header("cookie", format!("braid_session={TOKEN}"));
    if let Some(origin) = origin {
        builder = builder.header("origin", origin);
    }
    if let Some(site) = sec_fetch_site {
        builder = builder.header("sec-fetch-site", site);
    }
    let body = match body {
        Some(value) => {
            builder = builder.header("content-type", "application/json");
            Body::from(value.to_string())
        }
        None => Body::empty(),
    };
    with_connect(builder.body(body).expect("request"))
}

async fn send(rig: &Rig, request: Request<Body>) -> (StatusCode, Value, Option<String>) {
    let response = rig
        .router
        .clone()
        .oneshot(request)
        .await
        .expect("router responds");
    let status = response.status();
    let content_type = response
        .headers()
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let bytes = to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("body");
    let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, body, content_type)
}

fn hook_ids(body: &Value) -> Vec<String> {
    body["hooks"]
        .as_array()
        .expect("hooks array")
        .iter()
        .map(|hook| hook["id"].as_str().expect("hook id").to_owned())
        .collect()
}

async fn wait_for_marker(path: &Path) {
    for _ in 0..300 {
        if std::fs::read_to_string(path).is_ok_and(|contents| contents == "ran") {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting for {}", path.display());
}

#[tokio::test]
async fn hooks_routes_require_authentication_and_never_fall_through_the_spa() {
    let rig = rig_with(HostKind::LocalEmbedded, Some(&old_doc())).await;

    let (status, body, content_type) =
        send(&rig, bearer_request("GET", "/api/hooks", None, None)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    assert_eq!(body["code"], "unauthenticated");
    assert_eq!(content_type.as_deref(), Some("application/json"));

    let (status, body, _) = send(
        &rig,
        bearer_request(
            "PUT",
            "/api/hooks",
            None,
            Some(json!({ "contents": new_doc() })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    assert_eq!(body["code"], "unauthenticated");

    let (status, body, _) = send(
        &rig,
        bearer_request("POST", "/api/hooks/reload", None, None),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    assert_eq!(body["code"], "unauthenticated");

    let (status, _, _) = send(
        &rig,
        bearer_request("GET", "/api/hooks/not-a-route", Some(TOKEN), None),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "an unmatched /api path must not be swallowed by the SPA fallback"
    );
    let (status, _, content_type) =
        send(&rig, bearer_request("GET", "/some/spa/route", None, None)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        content_type
            .as_deref()
            .is_some_and(|value| value.starts_with("text/html")),
        "the embedded bundle must serve client routes as HTML"
    );
}

#[tokio::test]
async fn local_embedded_put_validates_writes_atomically_and_hot_replaces_specs() {
    let rig = rig_with(HostKind::LocalEmbedded, Some(&old_doc())).await;

    let (status, body, _) =
        send(&rig, bearer_request("GET", "/api/hooks", Some(TOKEN), None)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["editable"], true);
    assert_eq!(hook_ids(&body), vec!["old"]);
    assert_eq!(body["hooks"][0]["event"], "changes.committed");
    assert_eq!(body["hooks"][0]["cwd"], "host");

    let contents = new_doc();
    let (status, body, _) = send(
        &rig,
        bearer_request(
            "PUT",
            "/api/hooks",
            Some(TOKEN),
            Some(json!({ "contents": contents })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["editable"], true);
    assert_eq!(hook_ids(&body), vec!["new"]);
    assert_eq!(
        std::fs::read_to_string(rig.dir.path().join("hooks.toml")).expect("hooks file"),
        contents,
        "the candidate document must be written atomically as the single source of truth"
    );
    let active = rig.runtime.hook_specs();
    assert_eq!(
        active
            .iter()
            .map(|spec| spec.id.as_str())
            .collect::<Vec<_>>(),
        vec!["new"]
    );

    rig.runtime
        .notify_checkout_committed(
            "ws-1",
            Some("thread-1"),
            "braid/thread-1",
            "abc123",
            Some("Reloaded hook applies"),
        )
        .await;
    wait_for_marker(&rig.dir.path().join("new.marker")).await;
    assert!(
        !rig.dir.path().join("old.marker").exists(),
        "the removed hook must not run after hot reload"
    );
}

#[tokio::test]
async fn invalid_put_and_reload_keep_old_file_and_active_specs() {
    let rig = rig_with(HostKind::LocalEmbedded, Some(&old_doc())).await;
    let hooks_path = rig.dir.path().join("hooks.toml");
    let initial_file = std::fs::read_to_string(&hooks_path).expect("initial file");

    for doc in [
        "[[hooks]]\nid = \"bad\"\nevent = \"turn.finish\"\ncommand = \"/usr/bin/true\"\n",
        "[[hooks]]\nid = \"same\"\nevent = \"turn.ended\"\ncommand = \"/usr/bin/true\"\n\n[[hooks]]\nid = \"same\"\nevent = \"turn.started\"\ncommand = \"/usr/bin/true\"\n",
        "[[hooks]]\nid = \"bad\"\nevent = \"turn.ended\"\ncommand = \"/usr/bin/true\"\nwhen = { nope = \"x\" }\n",
        "[[hooks]]\nid = \"bad\"\nevent = \"turn.ended\"\ncommand = \"/usr/bin/true\"\nunknown = true\n",
        "[[hooks]]\nid = \"bad\"\nevent = \"turn.ended\"\ncommand = \"/usr/bin/true\"\ncwd = \"relative\"\n",
    ] {
        let (status, body, _) = send(
            &rig,
            bearer_request(
                "PUT",
                "/api/hooks",
                Some(TOKEN),
                Some(json!({ "contents": doc })),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["code"], "validation_failed", "{body}");
        assert_eq!(
            std::fs::read_to_string(&hooks_path).expect("old file"),
            initial_file,
            "a rejected candidate must not modify hooks.toml"
        );
        let (status, body, _) =
            send(&rig, bearer_request("GET", "/api/hooks", Some(TOKEN), None)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(hook_ids(&body), vec!["old"]);
    }

    std::fs::write(
        &hooks_path,
        "[[hooks]]\nid = \"bad\"\nevent = \"turn.ended\"\ncommand = \"/usr/bin/true\"\nwhen = { outcome = \"\" }\n",
    )
    .expect("invalid external edit");
    let (status, body, _) = send(
        &rig,
        bearer_request("POST", "/api/hooks/reload", Some(TOKEN), None),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "validation_failed", "{body}");
    let (_, body, _) = send(&rig, bearer_request("GET", "/api/hooks", Some(TOKEN), None)).await;
    assert_eq!(
        hook_ids(&body),
        vec!["old"],
        "a failed reload must keep the previous active specs"
    );

    std::fs::write(&hooks_path, new_doc()).expect("valid external edit");
    let (status, body, _) = send(
        &rig,
        bearer_request("POST", "/api/hooks/reload", Some(TOKEN), None),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(hook_ids(&body), vec!["new"]);
    let (_, body, _) = send(&rig, bearer_request("GET", "/api/hooks", Some(TOKEN), None)).await;
    assert_eq!(hook_ids(&body), vec!["new"]);
}

#[tokio::test]
async fn remote_headless_reads_hooks_but_is_forbidden_to_write_or_reload() {
    let rig = rig_with(HostKind::RemoteHeadless, Some(&old_doc())).await;
    let hooks_path = rig.dir.path().join("hooks.toml");
    let initial_file = std::fs::read_to_string(&hooks_path).expect("initial file");

    let (status, body, _) =
        send(&rig, bearer_request("GET", "/api/hooks", Some(TOKEN), None)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["editable"], false);
    assert_eq!(hook_ids(&body), vec!["old"]);

    let (status, body, _) = send(
        &rig,
        bearer_request(
            "PUT",
            "/api/hooks",
            Some(TOKEN),
            Some(json!({ "contents": new_doc() })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["code"], "forbidden", "{body}");
    assert_eq!(
        std::fs::read_to_string(&hooks_path).expect("old file"),
        initial_file,
        "a remote write must not modify hooks.toml"
    );
    assert_eq!(
        rig.runtime
            .hook_specs()
            .iter()
            .map(|spec| spec.id.clone())
            .collect::<Vec<_>>(),
        vec!["old"]
    );

    std::fs::write(&hooks_path, new_doc()).expect("external edit");
    let (status, body, _) = send(
        &rig,
        bearer_request("POST", "/api/hooks/reload", Some(TOKEN), None),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["code"], "forbidden", "{body}");
    let (_, body, _) = send(&rig, bearer_request("GET", "/api/hooks", Some(TOKEN), None)).await;
    assert_eq!(
        hook_ids(&body),
        vec!["old"],
        "a remote reload must not replace the active specs"
    );
}

#[tokio::test]
async fn local_embedded_cookie_writes_require_csrf_and_accepted_origin() {
    let rig = rig_with(HostKind::LocalEmbedded, Some(&old_doc())).await;
    let hooks_path = rig.dir.path().join("hooks.toml");
    let initial_file = std::fs::read_to_string(&hooks_path).expect("initial file");

    let body = Some(json!({ "contents": new_doc() }));
    for (name, request) in [
        (
            "cookie without origin or sec-fetch-site",
            cookie_request("PUT", "/api/hooks", None, None, body.clone()),
        ),
        (
            "cookie with cross-site sec-fetch-site",
            cookie_request("PUT", "/api/hooks", None, Some("cross-site"), body.clone()),
        ),
        (
            "cookie with foreign origin",
            cookie_request(
                "PUT",
                "/api/hooks",
                Some("https://evil.example"),
                None,
                body.clone(),
            ),
        ),
    ] {
        let (status, response, _) = send(&rig, request).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{name}: {response}");
        assert_eq!(response["code"], "forbidden", "{name}: {response}");
        assert_eq!(
            std::fs::read_to_string(&hooks_path).expect("old file"),
            initial_file,
            "{name} must not modify hooks.toml"
        );
    }

    let (status, response, _) = send(
        &rig,
        cookie_request(
            "PUT",
            "/api/hooks",
            Some("http://localhost:7420"),
            None,
            body,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(hook_ids(&response), vec!["new"]);
    assert_eq!(
        std::fs::read_to_string(&hooks_path).expect("hooks file"),
        new_doc()
    );

    let (status, response, _) = send(
        &rig,
        cookie_request(
            "POST",
            "/api/hooks/reload",
            Some("http://localhost:7420"),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(hook_ids(&response), vec!["new"]);
}
