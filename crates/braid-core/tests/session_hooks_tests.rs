//! End-to-end proof that a committed lifecycle event reaches a host hook.

use std::collections::BTreeMap;
use std::sync::Arc;

use braid_core::blob_store::BlobStore;
use braid_core::ports::ProviderRegistry;
use braid_core::runtime::hooks::{HookCwd, HookEventKind, HookSpec};
use braid_core::runtime::{Runtime, RuntimeConfig};
use braid_core::storage::{Storage, StorageConfig};
use braid_core::testing::{MockProvider, MockRegistry};
use braid_protocol::domain::{InteractionMode, PermissionMode};
use braid_protocol::host::ProviderCapabilities;
use braid_protocol::rpc::{Command, CommandEnvelope, ThreadCreateParams};

#[tokio::test]
async fn thread_started_reaches_a_host_hook() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = Storage::open(StorageConfig {
        data_dir: dir.path().to_path_buf(),
        ..StorageConfig::default()
    })
    .await
    .expect("storage");
    let project = storage
        .create_project("Hooks", &dir.path().to_string_lossy(), "main")
        .await
        .expect("project");
    let provider = Arc::new(MockProvider::new("codex", ProviderCapabilities::default()));
    let registry: Arc<dyn ProviderRegistry> = Arc::new(MockRegistry::new(vec![provider]));
    let spec = HookSpec {
        id: "capture-started".to_owned(),
        event: HookEventKind::ThreadStarted,
        command: "/bin/sh".to_owned(),
        args: vec!["-c".to_owned(), "cat > started.json".to_owned()],
        cwd: HookCwd::Host,
        timeout: std::time::Duration::from_secs(5),
        env: BTreeMap::new(),
        enabled: true,
    };
    let runtime = Runtime::spawn(
        storage.clone(),
        registry,
        BlobStore::new(dir.path().join("blobs")),
        RuntimeConfig {
            hooks: vec![spec],
            data_dir: dir.path().to_path_buf(),
            host_id: Some("test-host".to_owned()),
            outbox_poll_interval: std::time::Duration::from_millis(10),
            ..RuntimeConfig::default()
        },
    )
    .await
    .expect("runtime");

    let response = runtime
        .submit(CommandEnvelope {
            command_id: "create-thread".to_owned(),
            command: Command::ThreadCreate(ThreadCreateParams {
                project_id: project.project_id,
                title: "Hooked thread".to_owned(),
                provider: "codex".to_owned(),
                model: "gpt-5".to_owned(),
                reasoning_effort: None,
                permission_mode: PermissionMode::Supervised,
                interaction_mode: InteractionMode::Normal,
                workspace_mode: None,
            }),
        })
        .await
        .expect("create thread");
    assert_eq!(
        response.status,
        braid_protocol::rpc::CommandStatus::Accepted
    );

    let effect_file = dir.path().join("started.json");
    let mut captured = None;
    for _ in 0..200 {
        if effect_file.exists() {
            captured = Some(std::fs::read_to_string(&effect_file).expect("hook output"));
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let captured = captured.expect("hook output written by the background worker");
    let parsed: serde_json::Value = serde_json::from_str(&captured).expect("hook JSON");
    assert_eq!(parsed["event"], "thread.started");
    assert_eq!(parsed["thread_id"], response.data["thread_id"]);
    assert_eq!(parsed["host_id"], "test-host");

    runtime.shutdown().await;
}
