use super::*;

use super::*;

use braid_core::ports::{PortError, PullRequestPort, PullRequestSyncRequest};
use braid_core::runtime::RuntimePorts;
use braid_protocol::error::ErrorCode;
use braid_protocol::http::{PullRequestRecord, PullRequestState};

#[derive(Clone, Default)]
struct PrCalls {
    thread_ids: Vec<String>,
}

#[derive(Clone)]
struct MockPullRequestPort {
    calls: Arc<Mutex<PrCalls>>,
    records: Vec<PullRequestRecord>,
    fail: bool,
}

impl MockPullRequestPort {
    fn success(records: Vec<PullRequestRecord>) -> Self {
        Self {
            calls: Arc::new(Mutex::new(PrCalls::default())),
            records,
            fail: false,
        }
    }

    fn failing() -> Self {
        Self {
            calls: Arc::new(Mutex::new(PrCalls::default())),
            records: Vec::new(),
            fail: true,
        }
    }

    fn thread_ids(&self) -> Vec<String> {
        self.calls.lock().expect("PR calls lock").thread_ids.clone()
    }
}

#[async_trait::async_trait]
impl PullRequestPort for MockPullRequestPort {
    async fn sync(
        &self,
        request: PullRequestSyncRequest,
    ) -> Result<Vec<PullRequestRecord>, PortError> {
        self.calls
            .lock()
            .expect("PR calls lock")
            .thread_ids
            .push(request.thread_id);
        if self.fail {
            Err(PortError::new(ErrorCode::Internal, "PR sync unavailable"))
        } else {
            Ok(self.records.clone())
        }
    }
}

fn pr_records() -> Vec<PullRequestRecord> {
    let record = |number: i64, branch: &str, base: &str, stack_order: i64| PullRequestRecord {
        number,
        title: branch.to_owned(),
        state: PullRequestState::Open,
        head_branch: branch.to_owned(),
        base_branch: base.to_owned(),
        stack_order,
        url: format!("https://github.com/o/r/pull/{number}"),
    };
    vec![
        record(11, "feat/a", "main", 1),
        record(12, "feat/b", "feat/a", 2),
    ]
}

struct PrRig {
    _dir: tempfile::TempDir,
    storage: Storage,
    handle: RuntimeHandle,
    tid: String,
}

impl PrRig {
    async fn new(port: Arc<MockPullRequestPort>) -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        let storage = open_storage(dir.path()).await;
        let provider = Arc::new(MockProvider::new("codex", caps(true, true, true)));
        let registry: Arc<dyn ProviderRegistry> =
            Arc::new(MockRegistry::new(vec![provider.clone()]));
        let handle = Runtime::spawn_with_ports(
            storage.clone(),
            registry,
            BlobStore::new(dir.path().join("blobs")),
            fast_runtime_config(),
            RuntimePorts {
                pull_request: port,
                ..RuntimePorts::default()
            },
        )
        .await
        .expect("runtime should spawn with an injected pull-request port");
        let pid = project(&storage).await;
        let tid = create_thread(
            &handle,
            "pr-thread-create",
            &pid,
            "codex",
            PermissionMode::Supervised,
            InteractionMode::Normal,
        )
        .await;
        Self {
            _dir: dir,
            storage,
            handle,
            tid,
        }
    }

    async fn send(&self, id: &str) -> String {
        let response = self
            .handle
            .submit(envelope(
                id,
                message(
                    &self.tid,
                    "hello",
                    DispatchMode::StartImmediately,
                    DeliveryIntent::Auto,
                    None,
                    None,
                    None,
                ),
            ))
            .await
            .expect("submit");
        assert_eq!(response.status, CommandStatus::Accepted);
        response.data["turn_id"]
            .as_str()
            .expect("turn id")
            .to_owned()
    }

    async fn status(&self, turn_id: &str, expected: TurnStatus) -> bool {
        let storage = self.storage.clone();
        let turn_id = turn_id.to_owned();
        wait_until(move || {
            let storage = storage.clone();
            let turn_id = turn_id.clone();
            async move { turn_status(&storage, &turn_id).await == Some(expected) }
        })
        .await
    }
}

#[tokio::test]
async fn completed_turn_projects_pull_requests_and_persists_update_event() {
    let port = Arc::new(MockPullRequestPort::success(pr_records()));
    let rig = PrRig::new(port.clone()).await;
    let turn_id = rig.send("pr-success").await;
    assert!(
        rig.status(&turn_id, TurnStatus::Completed).await,
        "turn must complete while PR sync runs"
    );

    let storage = rig.storage.clone();
    let tid = rig.tid.clone();
    let projected = tokio::time::timeout(
        Duration::from_secs(10),
        wait_until(move || {
            let storage = storage.clone();
            let tid = tid.clone();
            async move {
                storage
                    .read_scalar_i64(&format!(
                        "SELECT COUNT(*) FROM proj_pull_requests WHERE thread_id = '{tid}'"
                    ))
                    .await
                    .is_ok_and(|count| count == 2)
            }
        }),
    )
    .await
    .expect("PR projection must settle within the bounded wait");
    assert!(
        projected,
        "both pull requests must be projected for the thread"
    );

    let rows = sqlx::query(
        "SELECT number, stack_order, state, head_branch, base_branch, url \
             FROM proj_pull_requests WHERE thread_id = ? ORDER BY stack_order",
    )
    .bind(&rig.tid)
    .fetch_all(rig.storage.read_pool())
    .await
    .expect("persisted pull requests");
    assert_eq!(rows.len(), 2);
    let orders: Vec<i64> = rows
        .iter()
        .map(|row| row.try_get::<i64, _>("stack_order").expect("stack_order"))
        .collect();
    assert_eq!(orders, vec![1, 2]);
    let numbers: Vec<i64> = rows
        .iter()
        .map(|row| row.try_get::<i64, _>("number").expect("number"))
        .collect();
    assert_eq!(numbers, vec![11, 12]);
    let heads: Vec<String> = rows
        .iter()
        .map(|row| {
            row.try_get::<String, _>("head_branch")
                .expect("head_branch")
        })
        .collect();
    assert_eq!(heads, vec!["feat/a", "feat/b"]);

    let types = committed_event_types(&rig.storage, &rig.tid).await;
    assert!(
        types
            .iter()
            .any(|event_type| event_type == "pull_requests_updated"),
        "a pull_requests_updated event must be persisted on the thread stream"
    );
    let payloads = committed_payloads(&rig.storage, &rig.tid, "pull_requests_updated").await;
    assert_eq!(
        payloads.len(),
        1,
        "exactly one update event must be persisted"
    );
    let records = payloads[0]["pull_requests"]
        .as_array()
        .expect("pull_requests array");
    assert_eq!(records.len(), 2, "the event must carry both records");
    assert!(
        records
            .iter()
            .any(|record| record["number"].as_i64() == Some(11)
                && record["stack_order"].as_i64() == Some(1))
    );
    assert!(
        records
            .iter()
            .any(|record| record["number"].as_i64() == Some(12)
                && record["stack_order"].as_i64() == Some(2))
    );
    assert!(
        port.thread_ids().contains(&rig.tid),
        "the port must receive the persisted thread id"
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn failing_pull_request_sync_keeps_turn_completed_and_omits_projection() {
    let port = Arc::new(MockPullRequestPort::failing());
    let rig = PrRig::new(port.clone()).await;
    let turn_id = rig.send("pr-failure").await;
    assert!(
        rig.status(&turn_id, TurnStatus::Completed).await,
        "a PR sync error must not fail the turn"
    );

    let storage = rig.storage.clone();
    assert!(
        wait_until(move || {
            let storage = storage.clone();
            async move {
                storage
                    .read_scalar_i64(
                        "SELECT COUNT(*) FROM outbox_effects WHERE effect_type = 'sync_pr' \
                             AND (status IN ('done', 'dead_letter') OR retry_count >= 1)",
                    )
                    .await
                    .is_ok_and(|count| count >= 1)
            }
        })
        .await,
        "the sync_pr effect must have finished its attempt"
    );
    assert_eq!(
        rig.storage
            .read_scalar_i64(&format!(
                "SELECT COUNT(*) FROM proj_pull_requests WHERE thread_id = '{}'",
                rig.tid
            ))
            .await
            .expect("projection count"),
        0,
        "a failed sync must leave no projected rows"
    );
    let types = committed_event_types(&rig.storage, &rig.tid).await;
    assert!(
        !types
            .iter()
            .any(|event_type| event_type == "pull_requests_updated"),
        "a failed sync must not persist an update event"
    );
    assert!(port.thread_ids().contains(&rig.tid));
    rig.handle.shutdown().await;
}
