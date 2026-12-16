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
                worktree_base_branch: None,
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
    for _ in 0..500 {
        // The hook shell creates the file before the redirection writes the payload; accept only
        // a non-empty document so a mid-write read cannot fail JSON parsing.
        if effect_file.exists() {
            let output = std::fs::read_to_string(&effect_file).expect("hook output");
            if !output.trim().is_empty() {
                captured = Some(output);
                break;
            }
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

#[tokio::test]
async fn checkout_hooks_reach_a_host_hook() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = Storage::open(StorageConfig {
        data_dir: dir.path().to_path_buf(),
        ..StorageConfig::default()
    })
    .await
    .expect("storage");
    let provider = Arc::new(MockProvider::new("codex", ProviderCapabilities::default()));
    let registry: Arc<dyn ProviderRegistry> = Arc::new(MockRegistry::new(vec![provider]));
    let specs = vec![
        HookSpec {
            id: "capture-committed".to_owned(),
            event: HookEventKind::ChangesCommitted,
            command: "/bin/sh".to_owned(),
            args: vec!["-c".to_owned(), "cat > committed.json".to_owned()],
            cwd: HookCwd::Host,
            timeout: std::time::Duration::from_secs(5),
            env: BTreeMap::new(),
            enabled: true,
        },
        HookSpec {
            id: "capture-pushed".to_owned(),
            event: HookEventKind::ChangesPushed,
            command: "/bin/sh".to_owned(),
            args: vec!["-c".to_owned(), "cat > pushed.json".to_owned()],
            cwd: HookCwd::Host,
            timeout: std::time::Duration::from_secs(5),
            env: BTreeMap::new(),
            enabled: true,
        },
    ];
    let runtime = Runtime::spawn(
        storage.clone(),
        registry,
        BlobStore::new(dir.path().join("blobs")),
        RuntimeConfig {
            hooks: specs,
            data_dir: dir.path().to_path_buf(),
            host_id: Some("test-host".to_owned()),
            outbox_poll_interval: std::time::Duration::from_millis(10),
            ..RuntimeConfig::default()
        },
    )
    .await
    .expect("runtime");

    runtime
        .notify_checkout_committed(
            "ws-1",
            Some("thread-1"),
            "braid/thread-1",
            "abc123",
            Some("Tighten the hook payload"),
        )
        .await;
    runtime
        .notify_checkout_pushed("ws-1", Some("thread-1"), "braid/thread-1", "abc123")
        .await;

    let committed_path = dir.path().join("committed.json");
    let pushed_path = dir.path().join("pushed.json");
    let mut committed = None;
    let mut pushed = None;
    for _ in 0..500 {
        // The hook shell creates each file before its redirection writes the payload, so a file
        // that exists may still be empty; accept it only once the payload has landed.
        if committed.is_none() && committed_path.exists() {
            let output = std::fs::read_to_string(&committed_path).expect("committed output");
            if !output.trim().is_empty() {
                committed = Some(output);
            }
        }
        if pushed.is_none() && pushed_path.exists() {
            let output = std::fs::read_to_string(&pushed_path).expect("pushed output");
            if !output.trim().is_empty() {
                pushed = Some(output);
            }
        }
        if committed.is_some() && pushed.is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }

    let committed: serde_json::Value =
        serde_json::from_str(&committed.expect("committed hook output")).expect("committed JSON");
    assert_eq!(committed["event"], "changes.committed");
    assert_eq!(committed["hook_version"], "braid.hook.v1");
    assert_eq!(committed["thread_id"], "thread-1");
    assert_eq!(committed["data"]["workspace_id"], "ws-1");
    assert_eq!(committed["data"]["branch"], "braid/thread-1");
    assert_eq!(committed["data"]["head"], "abc123");
    assert_eq!(committed["data"]["subject"], "Tighten the hook payload");

    let pushed: serde_json::Value =
        serde_json::from_str(&pushed.expect("pushed hook output")).expect("pushed JSON");
    assert_eq!(pushed["event"], "changes.pushed");
    assert_eq!(pushed["hook_version"], "braid.hook.v1");
    assert_eq!(pushed["thread_id"], "thread-1");
    assert_eq!(pushed["data"]["workspace_id"], "ws-1");
    assert_eq!(pushed["data"]["branch"], "braid/thread-1");
    assert_eq!(pushed["data"]["head"], "abc123");
    assert!(pushed["data"].get("subject").is_none());

    runtime.shutdown().await;
}
