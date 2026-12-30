//! Startup coverage for the hidden "No Project" space that `open_host_state` ensures.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::ConnectInfo;
use axum::http::{HeaderValue, Request, StatusCode};
use braid_core::auth::TokenService;
use braid_core::ports::ProviderRegistry;
use braid_core::runtime::{Runtime, RuntimeConfig};
use braid_core::testing::{MockProvider, MockRegistry};
use braid_protocol::host::HostKind;
use braid_server::assembly::open_host_state;
use braid_server::{ServerCollaborators, ServerConfig, ServerState, build_router};
use serde_json::Value;
use tempfile::tempdir;
use tower::ServiceExt;

const MEMORY_TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn request(method: &str, path: &str) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(path)
        .body(Body::empty())
        .expect("request")
}

fn with_bearer(mut req: Request<Body>, token: &str) -> Request<Body> {
    req.headers_mut().insert(
        "authorization",
        HeaderValue::from_str(&format!("Bearer {token}")).expect("bearer header"),
    );
    req
}

async fn http(router: Router, request: Request<Body>) -> axum::response::Response {
    let mut request = request;
    request
        .extensions_mut()
        .insert(ConnectInfo::<SocketAddr>(SocketAddr::from((
            [127, 0, 0, 1],
            51_515,
        ))));
    router
        .oneshot(request)
        .await
        .expect("router should respond")
}

async fn body_json(response: axum::response::Response) -> Value {
    serde_json::from_slice(
        &to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("response body"),
    )
    .expect("json response")
}

#[tokio::test]
async fn open_host_state_ensures_the_no_project_space_for_first_load() {
    let dir = tempdir().expect("temp dir");
    let data_dir = dir.path();
    let opened = open_host_state(data_dir)
        .await
        .expect("host state should open");

    let hidden = opened
        .storage
        .get_no_project_space()
        .await
        .expect("read hidden space")
        .expect("open_host_state must ensure the No Project space");
    assert_eq!(hidden.project_id, "no-project");

    let tokens = TokenService::with_memory_token(opened.storage.clone(), MEMORY_TOKEN);
    let provider = Arc::new(MockProvider::new("codex", Default::default()));
    let providers: Arc<dyn ProviderRegistry> = Arc::new(MockRegistry::new(vec![provider]));
    let runtime = Runtime::spawn(
        opened.storage.clone(),
        providers.clone(),
        opened.blobs.clone(),
        RuntimeConfig::default(),
    )
    .await
    .expect("runtime should spawn");
    let state = ServerState::with_collaborators(
        opened.storage,
        tokens,
        opened.pairing,
        opened.blobs,
        runtime,
        providers,
        opened.identity,
        ServerConfig {
            host_kind: HostKind::LocalEmbedded,
            ..ServerConfig::loopback()
        },
        ServerCollaborators {
            data_dir: data_dir.to_path_buf(),
            ..Default::default()
        },
    );
    let router = build_router(state);

    let response = http(
        router.clone(),
        with_bearer(request("GET", "/api/no-project"), MEMORY_TOKEN),
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "GET /api/no-project must succeed right after startup"
    );
    let body = body_json(response).await;
    assert_eq!(body["project_id"], "no-project");

    let workspaces = http(
        router.clone(),
        with_bearer(
            request("GET", "/api/projects/no-project/workspaces"),
            MEMORY_TOKEN,
        ),
    )
    .await;
    assert_eq!(
        workspaces.status(),
        StatusCode::OK,
        "GET /api/projects/no-project/workspaces must find the hidden space"
    );
    let workspaces = body_json(workspaces).await;
    assert!(
        workspaces["workspaces"].is_array(),
        "workspaces listing must carry a workspaces array: {workspaces}"
    );

    let listed = http(
        router,
        with_bearer(request("GET", "/api/projects"), MEMORY_TOKEN),
    )
    .await;
    assert_eq!(listed.status(), StatusCode::OK);
    let listed = body_json(listed).await;
    assert!(
        listed["projects"]
            .as_array()
            .expect("project array")
            .iter()
            .all(|project| project["project_id"] != "no-project"),
        "GET /api/projects must never list the hidden space"
    );
}
