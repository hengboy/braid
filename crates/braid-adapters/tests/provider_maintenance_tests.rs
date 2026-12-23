//! Behavior tests for provider update maintenance: compiled descriptors, digest guard, serialized
//! jobs, bounded output and post-update version verification. Offline and deterministic: every
//! latest-version lookup, command execution and clock read is injected.
//! Traceability: REQ-013 / AC-016 and the provider-update error boundaries.
//!
//! Assumed production interface: `braid_adapters::maintenance` provides
//! `ProviderMaintenanceService::new(registry: Arc<dyn ProviderRegistry>, lookup: Arc<dyn
//! LatestVersionLookup>, runner: Arc<dyn UpdateCommandRunner>, clock: Arc<dyn Clock>)` with
//! `check() -> Vec<ProviderUpdateCheck>`, `start(provider_id, command_digest) -> Result<String,
//! StartError>` and `status(job_id) -> Option<UpdateJob>`. `LatestVersionLookup::latest_version`
//! returns `Result<String, LookupError { Failed, Invalid, Timeout }>`; `UpdateCommandRunner::run`
//! takes `(program, &[String])` and returns `Result<CommandOutcome { exit_code, stdout, stderr },
//! String>`; `Clock::now()` returns `std::time::Instant`. `ProviderUpdateStart` is checked by the
//! server port `braid_core::ports::ProviderMaintenance { check, start, status }`, injected through
//! `ServerCollaborators.provider_maintenance`. The DTOs `ProviderUpdateCheck`, `UpdateAvailability`,
//! `UpdateJob`, `UpdateJobStatus` and `ProviderUpdateStart` live in `braid_protocol::rpc` and are
//! re-exported here. The command digest is lowercase hex SHA-256 of the exact command string, the
//! command is split into program + args, installed versions come from `registry.refresh()`, the
//! latest-version cache is keyed by provider, and output is a trailing 16 KiB window.

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use braid_adapters::maintenance::{
    Clock, CommandOutcome, LatestVersionLookup, LookupError, ProviderMaintenanceService,
    ProviderUpdateCheck, StartError, UpdateAvailability, UpdateCommandRunner, UpdateJob,
    UpdateJobStatus,
};
use braid_core::ports::{
    AdapterError, NormalizedAgentEvent, ProviderAdapter, ProviderRegistry, SteerAck, SteerInput,
    TurnContext, TurnHandle, UserInputAnswers,
};
use braid_protocol::domain::ApprovalDecision;
use braid_protocol::host::{
    ModelDescriptor, ProviderCapabilities, ProviderHealth, ProviderHealthStatus, ProviderSummary,
};
use sha2::{Digest, Sha256};
use tokio::sync::{Barrier, Notify, mpsc};

const TAIL_CAP: usize = 16 * 1024;

// ---- Injected boundary fakes ------------------------------------------------------------------

/// A registry adapter whose installed version and readiness are controllable in memory.
struct FakeProvider {
    id: &'static str,
    ready: bool,
    version: Arc<Mutex<String>>,
    probes: Arc<AtomicUsize>,
}

impl FakeProvider {
    fn new(id: &'static str, version: &str, ready: bool) -> Arc<Self> {
        Arc::new(Self {
            id,
            ready,
            version: Arc::new(Mutex::new(version.to_owned())),
            probes: Arc::new(AtomicUsize::new(0)),
        })
    }

    fn version_slot(&self) -> Arc<Mutex<String>> {
        self.version.clone()
    }
}

#[async_trait]
impl ProviderAdapter for FakeProvider {
    fn provider_id(&self) -> &'static str {
        self.id
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities::default()
    }

    async fn probe_health(&self) -> ProviderHealth {
        self.probes.fetch_add(1, Ordering::SeqCst);
        ProviderHealth {
            status: if self.ready {
                ProviderHealthStatus::Ready
            } else {
                ProviderHealthStatus::Error
            },
            detail: if self.ready {
                Some(
                    self.version
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .clone(),
                )
            } else {
                None
            },
        }
    }

    async fn list_models(&self) -> Result<Vec<ModelDescriptor>, AdapterError> {
        Ok(Vec::new())
    }

    async fn start_turn(
        &self,
        _ctx: TurnContext,
        _tx: mpsc::Sender<NormalizedAgentEvent>,
    ) -> Result<TurnHandle, AdapterError> {
        Err(AdapterError::Unsupported("test adapter".to_owned()))
    }

    async fn steer_turn(
        &self,
        _handle: &TurnHandle,
        _input: SteerInput,
    ) -> Result<SteerAck, AdapterError> {
        Err(AdapterError::Unsupported("test adapter".to_owned()))
    }

    async fn cancel(&self, _handle: &TurnHandle) -> Result<(), AdapterError> {
        Err(AdapterError::Unsupported("test adapter".to_owned()))
    }

    async fn respond_approval(
        &self,
        _handle: &TurnHandle,
        _request_id: &str,
        _decision: ApprovalDecision,
    ) -> Result<(), AdapterError> {
        Err(AdapterError::Unsupported("test adapter".to_owned()))
    }

    async fn respond_user_input(
        &self,
        _handle: &TurnHandle,
        _request_id: &str,
        _answers: UserInputAnswers,
    ) -> Result<(), AdapterError> {
        Err(AdapterError::Unsupported("test adapter".to_owned()))
    }
}

/// Registry whose `refresh` re-probes the adapters, so a post-update probe observes a new version.
struct FakeRegistry {
    providers: Vec<Arc<dyn ProviderAdapter>>,
    on_demand_calls: AtomicUsize,
}

impl FakeRegistry {
    fn new(providers: Vec<Arc<dyn ProviderAdapter>>) -> Arc<Self> {
        Arc::new(Self {
            providers,
            on_demand_calls: AtomicUsize::new(0),
        })
    }

    fn on_demand_calls(&self) -> usize {
        self.on_demand_calls.load(Ordering::SeqCst)
    }
}

impl ProviderRegistry for FakeRegistry {
    fn get(&self, provider_id: &str) -> Option<Arc<dyn ProviderAdapter>> {
        self.providers
            .iter()
            .find(|provider| provider.provider_id() == provider_id)
            .cloned()
    }

    fn summaries(&self) -> Vec<ProviderSummary> {
        self.providers
            .iter()
            .map(|provider| ProviderSummary {
                provider_id: provider.provider_id().to_owned(),
                display_name: provider.provider_id().to_owned(),
                catalog_is_authoritative: true,
                ..ProviderSummary::default()
            })
            .collect()
    }

    fn refresh(&self) -> Pin<Box<dyn Future<Output = Vec<ProviderSummary>> + Send + '_>> {
        Box::pin(async move {
            let mut out = Vec::new();
            for provider in &self.providers {
                let health = provider.probe_health().await;
                out.push(ProviderSummary {
                    provider_id: provider.provider_id().to_owned(),
                    display_name: provider.provider_id().to_owned(),
                    version: health.detail.clone(),
                    health,
                    catalog_is_authoritative: true,
                    ..ProviderSummary::default()
                });
            }
            out
        })
    }

    fn refresh_on_demand(&self) -> Pin<Box<dyn Future<Output = Vec<ProviderSummary>> + Send + '_>> {
        Box::pin(async move {
            self.on_demand_calls.fetch_add(1, Ordering::SeqCst);
            self.refresh().await
        })
    }
}

/// Lookup that returns a queued, independent expected result per provider and counts calls.
struct FakeLookup {
    responses: Mutex<HashMap<String, VecDeque<Result<String, LookupError>>>>,
    calls: AtomicUsize,
}

impl FakeLookup {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            responses: Mutex::new(HashMap::new()),
            calls: AtomicUsize::new(0),
        })
    }

    fn push(&self, provider: &str, result: Result<String, LookupError>) {
        self.responses
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(provider.to_owned())
            .or_default()
            .push_back(result);
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl LatestVersionLookup for FakeLookup {
    async fn latest_version(&self, provider_id: &str) -> Result<String, LookupError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.responses
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(provider_id)
            .expect("lookup response configured for provider")
            .pop_front()
            .expect("queued lookup response available")
    }
}

/// Lookup that never answers within the budget, for the four-second timeout boundary.
struct SleepingLookup {
    delay: Duration,
    calls: AtomicUsize,
}

impl SleepingLookup {
    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl LatestVersionLookup for SleepingLookup {
    async fn latest_version(&self, _provider_id: &str) -> Result<String, LookupError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        tokio::time::sleep(self.delay).await;
        Ok("9.9.9".to_owned())
    }
}

/// Mutable monotonic clock so a ten-minute cache can be exercised without waiting.
struct FakeClock {
    now: Mutex<Instant>,
}

impl FakeClock {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            now: Mutex::new(Instant::now()),
        })
    }

    fn advance(&self, by: Duration) {
        let mut guard = self.now.lock().unwrap_or_else(|e| e.into_inner());
        *guard += by;
    }
}

impl Clock for FakeClock {
    fn now(&self) -> Instant {
        *self.now.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Records every executed `(program, args)` once, can answer the CLI `--version` probe and can
/// upgrade a version slot on run.
struct FakeRunner {
    outcome: CommandOutcome,
    version_outcome: Mutex<Option<CommandOutcome>>,
    upgrade: Mutex<Option<(Arc<Mutex<String>>, String)>>,
    gate: Mutex<Option<Arc<Notify>>>,
    calls: Mutex<Vec<(String, Vec<String>)>>,
}

impl FakeRunner {
    fn new(outcome: CommandOutcome) -> Arc<Self> {
        Arc::new(Self {
            outcome,
            version_outcome: Mutex::new(None),
            upgrade: Mutex::new(None),
            gate: Mutex::new(None),
            calls: Mutex::new(Vec::new()),
        })
    }

    /// Answer the read-only `--version` probe while other commands keep `outcome`.
    fn answering_version(self: &Arc<Self>, version: &str) -> Arc<Self> {
        *self
            .version_outcome
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(success(version));
        self.clone()
    }

    fn upgrading(self: &Arc<Self>, slot: Arc<Mutex<String>>, version: &str) -> Arc<Self> {
        *self.upgrade.lock().unwrap_or_else(|e| e.into_inner()) = Some((slot, version.to_owned()));
        self.clone()
    }

    fn gated(self: &Arc<Self>, gate: Arc<Notify>) -> Arc<Self> {
        *self.gate.lock().unwrap_or_else(|e| e.into_inner()) = Some(gate);
        self.clone()
    }

    fn calls(&self) -> Vec<(String, Vec<String>)> {
        self.calls.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

#[async_trait]
impl UpdateCommandRunner for FakeRunner {
    async fn run(&self, program: &str, args: &[String]) -> Result<CommandOutcome, String> {
        self.calls
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((program.to_owned(), args.to_vec()));
        let version_outcome = self
            .version_outcome
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if args.len() == 1
            && args[0] == "--version"
            && let Some(outcome) = version_outcome
        {
            return Ok(outcome);
        }
        let gate = self.gate.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(gate) = gate {
            gate.notified().await;
        }
        let upgrade = self
            .upgrade
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some((slot, version)) = upgrade {
            *slot.lock().unwrap_or_else(|e| e.into_inner()) = version;
        }
        Ok(self.outcome.clone())
    }
}

/// Runner that holds every update at a shared barrier and upgrades the program's slot.
struct ParallelRunner {
    barrier: Arc<Barrier>,
    slots: HashMap<String, (Arc<Mutex<String>>, String)>,
    calls: Mutex<Vec<String>>,
}

impl ParallelRunner {
    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

#[async_trait]
impl UpdateCommandRunner for ParallelRunner {
    async fn run(&self, program: &str, _args: &[String]) -> Result<CommandOutcome, String> {
        self.calls
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(program.to_owned());
        self.barrier.wait().await;
        if let Some((slot, version)) = self.slots.get(program) {
            *slot.lock().unwrap_or_else(|e| e.into_inner()) = version.clone();
        }
        Ok(success("ok"))
    }
}

/// Runner that answers `opencode --version` and flips both version sources on `opencode upgrade`.
struct OpenCodeVersionRunner {
    version: Mutex<String>,
    provider_version: Arc<Mutex<String>>,
    calls: Mutex<Vec<(String, Vec<String>)>>,
}

impl OpenCodeVersionRunner {
    fn new(provider_version: Arc<Mutex<String>>) -> Arc<Self> {
        Arc::new(Self {
            version: Mutex::new("0.5.0".to_owned()),
            provider_version,
            calls: Mutex::new(Vec::new()),
        })
    }

    fn calls(&self) -> Vec<(String, Vec<String>)> {
        self.calls.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

#[async_trait]
impl UpdateCommandRunner for OpenCodeVersionRunner {
    async fn run(&self, program: &str, args: &[String]) -> Result<CommandOutcome, String> {
        self.calls
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((program.to_owned(), args.to_vec()));
        match (program, args) {
            ("opencode", [flag]) if flag == "--version" => {
                let version = self
                    .version
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                Ok(success(&version))
            }
            ("opencode", [subcommand]) if subcommand == "upgrade" => {
                *self.version.lock().unwrap_or_else(|e| e.into_inner()) = "0.6.0".to_owned();
                *self
                    .provider_version
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = "0.6.0".to_owned();
                Ok(success("upgraded opencode"))
            }
            _ => Ok(success("ok")),
        }
    }
}

fn success(stdout: &str) -> CommandOutcome {
    CommandOutcome {
        exit_code: 0,
        stdout: stdout.as_bytes().to_vec(),
        stderr: Vec::new(),
    }
}

fn failure(stdout: Vec<u8>) -> CommandOutcome {
    CommandOutcome {
        exit_code: 1,
        stdout,
        stderr: Vec::new(),
    }
}

fn digest(command: &str) -> String {
    hex::encode(Sha256::digest(command.as_bytes()))
}

fn service(
    providers: Vec<Arc<dyn ProviderAdapter>>,
    lookup: Arc<dyn LatestVersionLookup>,
    runner: Arc<dyn UpdateCommandRunner>,
    clock: Arc<dyn Clock>,
) -> (ProviderMaintenanceService, Arc<FakeRegistry>) {
    let registry = FakeRegistry::new(providers);
    let maintenance = ProviderMaintenanceService::new(
        registry.clone() as Arc<dyn ProviderRegistry>,
        lookup,
        runner,
        clock,
    );
    (maintenance, registry)
}

fn check_for<'a>(checks: &'a [ProviderUpdateCheck], id: &str) -> &'a ProviderUpdateCheck {
    checks
        .iter()
        .find(|check| check.provider_id == id)
        .unwrap_or_else(|| panic!("no check reported for {id}: {checks:?}"))
}

fn assert_no_action(check: &ProviderUpdateCheck) {
    assert!(
        check.command.is_none() && check.command_digest.is_none(),
        "an update command or digest must not appear without an available update: {check:?}"
    );
}

async fn wait_status(
    service: &ProviderMaintenanceService,
    job_id: &str,
    target: UpdateJobStatus,
) -> UpdateJob {
    for _ in 0..300 {
        if let Some(job) = service.status(job_id).await
            && job.status == target
        {
            return job;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("job {job_id} did not reach {target:?}");
}

// ---- Check behavior --------------------------------------------------------------------------

#[tokio::test]
async fn check_reports_versions_command_and_digest_for_builtin_providers() {
    let codex = FakeProvider::new("codex", "1.0.0", true);
    let claude = FakeProvider::new("claude", "2.0.0", true);
    let opencode = FakeProvider::new("opencode", "0.5.0", true);
    let antigravity = FakeProvider::new("antigravity", "1.5.30", true);
    let acp = FakeProvider::new("acp-agent", "1.0.0", true);
    let sdk = FakeProvider::new("claude_sdk", "1.0.0", true);

    let lookup = FakeLookup::new();
    lookup.push("codex", Ok("2.0.0".to_owned()));
    lookup.push("claude", Ok("2.0.0".to_owned()));
    lookup.push("opencode", Ok("0.6.0".to_owned()));
    lookup.push("antigravity", Ok("1.6.1".to_owned()));
    lookup.push("acp-agent", Ok("9.0.0".to_owned()));
    lookup.push("claude_sdk", Ok("9.0.0".to_owned()));
    let (maintenance, _) = service(
        vec![codex, claude, opencode, antigravity, acp, sdk],
        lookup.clone(),
        FakeRunner::new(success("ok")).answering_version("0.5.0"),
        FakeClock::new(),
    );

    let checks = maintenance.check().await;

    let c = check_for(&checks, "codex");
    assert_eq!(c.installed_version.as_deref(), Some("1.0.0"));
    assert_eq!(c.latest_version.as_deref(), Some("2.0.0"));
    assert_eq!(c.availability, UpdateAvailability::Available);
    assert_eq!(c.command.as_deref(), Some("codex update"));
    assert_eq!(
        c.command_digest.as_deref(),
        Some(digest("codex update").as_str())
    );

    let c = check_for(&checks, "opencode");
    assert_eq!(c.installed_version.as_deref(), Some("0.5.0"));
    assert_eq!(c.availability, UpdateAvailability::Available);
    assert_eq!(c.command.as_deref(), Some("opencode upgrade"));
    assert_eq!(
        c.command_digest.as_deref(),
        Some(digest("opencode upgrade").as_str())
    );

    let c = check_for(&checks, "claude");
    assert_eq!(c.availability, UpdateAvailability::UpToDate);
    assert_eq!(c.latest_version.as_deref(), Some("2.0.0"));
    assert_no_action(c);

    let c = check_for(&checks, "antigravity");
    assert_eq!(c.installed_version.as_deref(), Some("1.5.30"));
    assert_eq!(c.latest_version.as_deref(), Some("1.6.1"));
    assert_eq!(c.availability, UpdateAvailability::Available);
    assert_eq!(c.command.as_deref(), Some("agy update"));
    assert_eq!(
        c.command_digest.as_deref(),
        Some(digest("agy update").as_str())
    );

    for unsupported in ["acp-agent", "claude_sdk"] {
        let c = check_for(&checks, unsupported);
        assert_eq!(
            c.availability,
            UpdateAvailability::Unsupported,
            "{unsupported} must be unsupported"
        );
        assert_no_action(c);
    }
    assert_eq!(
        lookup.calls(),
        4,
        "only compiled descriptors look up a latest version"
    );
}

#[tokio::test]
async fn antigravity_update_runs_agy_update_and_verifies_the_probed_version() {
    let provider = FakeProvider::new("antigravity", "1.5.30", true);
    let slot = provider.version_slot();
    let lookup = FakeLookup::new();
    lookup.push("antigravity", Ok("1.6.1".to_owned()));
    let runner = FakeRunner::new(success("Updated Antigravity CLI to 1.6.1"))
        .upgrading(slot, "1.6.1")
        .answering_version("1.6.1");
    let (maintenance, _) = service(vec![provider], lookup, runner.clone(), FakeClock::new());

    let checks = maintenance.check().await;
    let c = check_for(&checks, "antigravity");
    assert_eq!(c.availability, UpdateAvailability::Available);
    let expected = c.command_digest.clone().expect("available update digest");
    let job_id = maintenance
        .start("antigravity", &expected)
        .await
        .expect("matching digest starts");
    let job = wait_status(&maintenance, &job_id, UpdateJobStatus::Succeeded).await;

    assert_eq!(
        runner.calls(),
        vec![
            ("agy".to_owned(), vec!["update".to_owned()]),
            ("agy".to_owned(), vec!["--version".to_owned()]),
        ],
        "the compiled Antigravity update must run `agy update` once and verify with `agy --version`"
    );
    assert_eq!(job.provider_id, "antigravity");
    assert!(job.restart_advisory.is_none());
}

#[tokio::test]
async fn update_checks_use_the_passive_refresh_path() {
    let codex = FakeProvider::new("codex", "1.0.0", true);
    let lookup = FakeLookup::new();
    lookup.push("codex", Ok("1.0.0".to_owned()));
    let (maintenance, registry) = service(
        vec![codex],
        lookup,
        FakeRunner::new(success("ok")).answering_version("1.0.0"),
        FakeClock::new(),
    );

    let _ = maintenance.check().await;
    assert_eq!(
        registry.on_demand_calls(),
        0,
        "update checks must stay on the passive registry refresh and never start a managed server"
    );
}

/// Runner whose `--version` answer never arrives inside the maintenance probe budget.
struct WedgedVersionRunner {
    delay: Duration,
    calls: AtomicUsize,
}

impl WedgedVersionRunner {
    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl UpdateCommandRunner for WedgedVersionRunner {
    async fn run(&self, _program: &str, _args: &[String]) -> Result<CommandOutcome, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        tokio::time::sleep(self.delay).await;
        Ok(success("0.5.0"))
    }
}

#[tokio::test]
async fn opencode_installed_version_always_comes_from_the_cli_not_the_health_detail() {
    // A server URL in the health detail parses as a bogus numeric version (`127.0.0.1`), so the
    // CLI answer must be authoritative for OpenCode even when the detail looks parseable.
    for summary_version in ["http://127.0.0.1:4096", "attached to http://127.0.0.1:4096"] {
        let provider = FakeProvider::new("opencode", summary_version, true);
        let slot = provider.version_slot();
        let lookup = FakeLookup::new();
        lookup.push("opencode", Ok("0.6.0".to_owned()));
        let runner = OpenCodeVersionRunner::new(slot);
        let (maintenance, _) = service(vec![provider], lookup, runner.clone(), FakeClock::new());

        let checks = maintenance.check().await;
        let c = check_for(&checks, "opencode");
        assert_eq!(
            c.installed_version.as_deref(),
            Some("0.5.0"),
            "{summary_version} must not supply the installed version"
        );
        assert_eq!(c.latest_version.as_deref(), Some("0.6.0"));
        assert_eq!(c.availability, UpdateAvailability::Available);
        assert_eq!(c.command.as_deref(), Some("opencode upgrade"));
        assert!(
            runner.calls().iter().any(|(program, args)| {
                program == "opencode" && args.len() == 1 && args[0] == "--version"
            }),
            "installed version must come from `opencode --version`: {:?}",
            runner.calls()
        );

        let job_id = maintenance
            .start("opencode", &digest("opencode upgrade"))
            .await
            .expect("matching digest starts");
        let job = wait_status(&maintenance, &job_id, UpdateJobStatus::Succeeded).await;
        assert!(
            job.restart_advisory.is_some(),
            "a verified OpenCode success must advise an application restart"
        );
    }
}

#[tokio::test]
async fn wedged_opencode_version_probe_is_bounded_and_never_reports_available() {
    // A path is unparseable, so the installed version can only come from the CLI probe; that
    // probe must not be allowed to hang the check.
    let provider = FakeProvider::new("opencode", "/usr/local/bin/opencode", true);
    let lookup = FakeLookup::new();
    lookup.push("opencode", Ok("0.9.0".to_owned()));
    let runner = Arc::new(WedgedVersionRunner {
        delay: Duration::from_secs(30),
        calls: AtomicUsize::new(0),
    });
    let (maintenance, _) = service(vec![provider], lookup, runner.clone(), FakeClock::new());

    let started = Instant::now();
    let checks = maintenance.check().await;
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(6),
        "the version probe must be bounded well below the 30s sleep, took {elapsed:?}"
    );
    assert_eq!(runner.calls(), 1, "the wedged probe must be attempted once");
    let c = check_for(&checks, "opencode");
    assert_ne!(
        c.availability,
        UpdateAvailability::Available,
        "a missing version probe must never look like an available update: {c:?}"
    );
    assert!(
        matches!(
            c.availability,
            UpdateAvailability::Unknown | UpdateAvailability::Unsupported
        ),
        "a wedged version probe must report unknown or unsupported: {c:?}"
    );
    assert_no_action(c);
}

#[tokio::test]
async fn check_and_start_probe_the_opencode_cli_when_the_summary_version_is_a_path() {
    // A URL or filesystem path is a valid summary version slot but never a version. The CLI
    // itself must be asked, and the post-update verification must accept the probe's new answer.
    let provider = FakeProvider::new("opencode", "/usr/local/bin/opencode", true);
    let slot = provider.version_slot();
    let lookup = FakeLookup::new();
    lookup.push("opencode", Ok("0.6.0".to_owned()));
    let runner = OpenCodeVersionRunner::new(slot);
    let (maintenance, _) = service(vec![provider], lookup, runner.clone(), FakeClock::new());

    let checks = maintenance.check().await;
    let c = check_for(&checks, "opencode");
    assert_eq!(c.installed_version.as_deref(), Some("0.5.0"));
    assert_eq!(c.latest_version.as_deref(), Some("0.6.0"));
    assert_eq!(c.availability, UpdateAvailability::Available);
    assert_eq!(c.command.as_deref(), Some("opencode upgrade"));
    assert_eq!(
        c.command_digest.as_deref(),
        Some(digest("opencode upgrade").as_str())
    );
    assert!(
        runner.calls().iter().any(|(program, args)| {
            program == "opencode" && args.len() == 1 && args[0] == "--version"
        }),
        "installed version must come from `opencode --version` when the summary is a path: {:?}",
        runner.calls()
    );

    let job_id = maintenance
        .start("opencode", &digest("opencode upgrade"))
        .await
        .expect("matching digest starts");
    let job = wait_status(&maintenance, &job_id, UpdateJobStatus::Succeeded).await;

    assert_eq!(
        runner
            .calls()
            .iter()
            .filter(|(program, args)| program == "opencode"
                && args.len() == 1
                && args[0] == "upgrade")
            .count(),
        1,
        "the compiled upgrade command must run exactly once"
    );
    assert!(
        job.output_tail.contains("upgraded opencode"),
        "captured output is missing: {}",
        job.output_tail
    );
    assert!(
        job.restart_advisory.is_some(),
        "OpenCode success must advise an application restart"
    );
}

#[tokio::test]
async fn check_marks_only_a_newer_latest_version_as_available() {
    for (installed, latest, expected) in [
        ("1.0.0", "2.0.0", UpdateAvailability::Available),
        ("2.0.0", "2.0.0", UpdateAvailability::UpToDate),
        ("2.0.0", "1.0.0", UpdateAvailability::UpToDate),
    ] {
        let provider = FakeProvider::new("codex", installed, true);
        let lookup = FakeLookup::new();
        lookup.push("codex", Ok(latest.to_owned()));
        let (maintenance, _) = service(
            vec![provider],
            lookup,
            FakeRunner::new(success("ok")),
            FakeClock::new(),
        );
        let checks = maintenance.check().await;
        let c = check_for(&checks, "codex");
        assert_eq!(c.availability, expected, "{installed} -> {latest}");
        if expected == UpdateAvailability::Available {
            assert!(c.command.is_some() && c.command_digest.is_some());
        } else {
            assert_no_action(c);
        }
    }
}

#[tokio::test]
async fn opencode_v2_latest_is_available_to_v2_and_v1_installs() {
    // The old npm `latest` pointer was 1.19.6 while the current line is v2 on GitHub Releases; a
    // v2.5.1 install must see 2.6.3 as available, and so must a v1.19.6 install.
    for installed in ["2.5.1", "1.19.6"] {
        let provider = FakeProvider::new("opencode", "/usr/local/bin/opencode", true);
        let lookup = FakeLookup::new();
        lookup.push("opencode", Ok("2.6.3".to_owned()));
        let runner = FakeRunner::new(success("ok")).answering_version(installed);
        let (maintenance, _) = service(vec![provider], lookup, runner, FakeClock::new());

        let checks = maintenance.check().await;
        let c = check_for(&checks, "opencode");
        assert_eq!(c.installed_version.as_deref(), Some(installed));
        assert_eq!(c.latest_version.as_deref(), Some("2.6.3"));
        assert_eq!(
            c.availability,
            UpdateAvailability::Available,
            "{installed} -> 2.6.3 must be available"
        );
        assert_eq!(c.command.as_deref(), Some("opencode upgrade"));
        assert_eq!(
            c.command_digest.as_deref(),
            Some(digest("opencode upgrade").as_str())
        );
    }
}

#[tokio::test]
async fn check_reports_unknown_for_unparseable_installed_or_failed_lookup() {
    for (installed, lookup_result) in [
        ("not-a-version", Ok("2.0.0".to_owned())),
        ("1.0.0", Err(LookupError::Invalid)),
        ("1.0.0", Err(LookupError::Failed)),
        ("1.0.0", Err(LookupError::Timeout)),
    ] {
        let provider = FakeProvider::new("codex", installed, true);
        let lookup = FakeLookup::new();
        lookup.push("codex", lookup_result);
        let (maintenance, _) = service(
            vec![provider],
            lookup,
            FakeRunner::new(success("ok")),
            FakeClock::new(),
        );
        let checks = maintenance.check().await;
        let c = check_for(&checks, "codex");
        assert_eq!(c.availability, UpdateAvailability::Unknown, "{installed}");
        assert_ne!(c.availability, UpdateAvailability::Available);
        assert_no_action(c);
    }
}

#[tokio::test]
async fn check_reports_non_ready_provider_unsupported_and_start_changes_nothing() {
    let provider = FakeProvider::new("codex", "1.0.0", false);
    let lookup = FakeLookup::new();
    let runner = FakeRunner::new(success("ok"));
    let (maintenance, _) = service(vec![provider], lookup, runner.clone(), FakeClock::new());

    let checks = maintenance.check().await;
    let c = check_for(&checks, "codex");
    assert_eq!(c.availability, UpdateAvailability::Unsupported);
    assert_no_action(c);

    let start = maintenance.start("codex", &digest("codex update")).await;
    assert_eq!(start, Err(StartError::NotReady));
    assert!(
        runner.calls().is_empty(),
        "a non-ready provider must never execute"
    );
}

#[tokio::test]
async fn start_rejects_a_mismatched_digest_without_executing() {
    let provider = FakeProvider::new("codex", "1.0.0", true);
    let slot = provider.version_slot();
    let lookup = FakeLookup::new();
    lookup.push("codex", Ok("2.0.0".to_owned()));
    let runner = FakeRunner::new(success("ok")).upgrading(slot, "2.0.0");
    let (maintenance, _) = service(vec![provider], lookup, runner.clone(), FakeClock::new());

    let checks = maintenance.check().await;
    let expected = check_for(&checks, "codex")
        .command_digest
        .clone()
        .expect("available update digest");
    let wrong = "0".repeat(64);
    assert_eq!(
        maintenance.start("codex", &wrong).await,
        Err(StartError::DigestMismatch)
    );
    assert!(
        runner.calls().is_empty(),
        "digest mismatch must not run the command"
    );

    let job_id = maintenance
        .start("codex", &expected)
        .await
        .expect("matching digest starts");
    let job = wait_status(&maintenance, &job_id, UpdateJobStatus::Succeeded).await;
    assert_eq!(job.provider_id, "codex");
}

#[tokio::test]
async fn start_reports_busy_while_a_job_runs_without_executing_a_second_time() {
    let provider = FakeProvider::new("codex", "1.0.0", true);
    let slot = provider.version_slot();
    let lookup = FakeLookup::new();
    lookup.push("codex", Ok("2.0.0".to_owned()));
    let gate = Arc::new(Notify::new());
    let runner = FakeRunner::new(success("ok"))
        .upgrading(slot, "2.0.0")
        .gated(gate.clone());
    let (maintenance, _) = service(vec![provider], lookup, runner.clone(), FakeClock::new());

    let checks = maintenance.check().await;
    let expected = check_for(&checks, "codex")
        .command_digest
        .clone()
        .expect("available update digest");
    let first = maintenance
        .start("codex", &expected)
        .await
        .expect("first start accepted");
    for _ in 0..300 {
        if runner.calls().len() == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(runner.calls().len(), 1, "first job must be running");

    assert_eq!(
        maintenance.start("codex", &expected).await,
        Err(StartError::Busy)
    );
    assert_eq!(
        runner.calls().len(),
        1,
        "a busy start must not run the command"
    );

    gate.notify_one();
    wait_status(&maintenance, &first, UpdateJobStatus::Succeeded).await;
}

#[tokio::test]
async fn updates_for_different_providers_run_in_parallel() {
    let codex = FakeProvider::new("codex", "1.0.0", true);
    let claude = FakeProvider::new("claude", "1.0.0", true);
    let lookup = FakeLookup::new();
    lookup.push("codex", Ok("2.0.0".to_owned()));
    lookup.push("claude", Ok("2.0.0".to_owned()));
    let barrier = Arc::new(Barrier::new(3));
    let slots = HashMap::from([
        (
            "codex".to_owned(),
            (codex.version_slot(), "2.0.0".to_owned()),
        ),
        (
            "claude".to_owned(),
            (claude.version_slot(), "2.0.0".to_owned()),
        ),
    ]);
    let runner = Arc::new(ParallelRunner {
        barrier: Arc::clone(&barrier),
        slots,
        calls: Mutex::new(Vec::new()),
    });
    let (maintenance, _) = service(
        vec![codex, claude],
        lookup,
        runner.clone(),
        FakeClock::new(),
    );

    let checks = maintenance.check().await;
    let codex_digest = check_for(&checks, "codex")
        .command_digest
        .clone()
        .expect("codex update digest");
    let claude_digest = check_for(&checks, "claude")
        .command_digest
        .clone()
        .expect("claude update digest");

    let codex_job = maintenance
        .start("codex", &codex_digest)
        .await
        .expect("codex start accepted");
    let claude_job = maintenance
        .start("claude", &claude_digest)
        .await
        .expect("claude start accepted while codex runs");

    tokio::time::timeout(Duration::from_secs(2), barrier.wait())
        .await
        .expect("both provider updates must reach the runner concurrently");
    assert_eq!(runner.calls(), vec!["codex", "claude"]);

    let codex_done = wait_status(&maintenance, &codex_job, UpdateJobStatus::Succeeded).await;
    let claude_done = wait_status(&maintenance, &claude_job, UpdateJobStatus::Succeeded).await;
    assert_eq!(codex_done.provider_id, "codex");
    assert_eq!(claude_done.provider_id, "claude");
}

#[tokio::test]
async fn start_rejects_unsupported_providers_without_executing() {
    for id in ["acp-agent", "claude_sdk"] {
        let provider = FakeProvider::new(id, "1.0.0", true);
        let lookup = FakeLookup::new();
        let runner = FakeRunner::new(success("ok"));
        let (maintenance, _) = service(vec![provider], lookup, runner.clone(), FakeClock::new());
        let start = maintenance.start(id, &digest("anything")).await;
        assert_eq!(start, Err(StartError::Unsupported), "{id}");
        assert!(runner.calls().is_empty(), "{id} must never execute");
    }
}

// ---- Job outcome behavior --------------------------------------------------------------------

#[tokio::test]
async fn successful_job_runs_the_exact_command_once_and_verifies_the_fetched_version() {
    let provider = FakeProvider::new("codex", "1.0.0", true);
    let slot = provider.version_slot();
    let probes = provider.probes.clone();
    let lookup = FakeLookup::new();
    lookup.push("codex", Ok("2.0.0".to_owned()));
    let runner = FakeRunner::new(success("updated codex successfully")).upgrading(slot, "2.0.0");
    let (maintenance, _) = service(vec![provider], lookup, runner.clone(), FakeClock::new());

    let checks = maintenance.check().await;
    let expected = check_for(&checks, "codex")
        .command_digest
        .clone()
        .expect("available update digest");
    let job_id = maintenance
        .start("codex", &expected)
        .await
        .expect("start accepted");
    let job = wait_status(&maintenance, &job_id, UpdateJobStatus::Succeeded).await;

    assert_eq!(
        runner.calls(),
        vec![("codex".to_owned(), vec!["update".to_owned()])],
        "the compiled command must run exactly once"
    );
    assert!(
        job.output_tail.contains("updated codex successfully"),
        "captured output is missing: {}",
        job.output_tail
    );
    assert!(
        job.restart_advisory.is_none(),
        "codex needs no restart advisory"
    );
    assert!(
        probes.load(Ordering::SeqCst) >= 2,
        "success must re-probe the registry after the command"
    );
}

#[tokio::test]
async fn nonzero_exit_reports_failed_with_bounded_output_tail() {
    let provider = FakeProvider::new("codex", "1.0.0", true);
    let lookup = FakeLookup::new();
    lookup.push("codex", Ok("2.0.0".to_owned()));
    let runner = FakeRunner::new(failure(b"building\nupdate failed: code 42\n".to_vec()));
    let (maintenance, _) = service(vec![provider], lookup, runner, FakeClock::new());

    let checks = maintenance.check().await;
    let expected = check_for(&checks, "codex")
        .command_digest
        .clone()
        .expect("available update digest");
    let job_id = maintenance
        .start("codex", &expected)
        .await
        .expect("start accepted");
    let job = wait_status(&maintenance, &job_id, UpdateJobStatus::Failed).await;
    assert!(
        job.output_tail.contains("update failed: code 42"),
        "failed job must keep the output tail: {}",
        job.output_tail
    );
    assert!(job.output_tail.len() <= TAIL_CAP);
}

#[tokio::test]
async fn post_update_probe_still_reporting_old_version_reports_failed() {
    let provider = FakeProvider::new("codex", "1.0.0", true);
    let lookup = FakeLookup::new();
    lookup.push("codex", Ok("2.0.0".to_owned()));
    let runner = FakeRunner::new(success("claimed success but version unchanged"));
    let (maintenance, _) = service(vec![provider], lookup, runner, FakeClock::new());

    let checks = maintenance.check().await;
    let expected = check_for(&checks, "codex")
        .command_digest
        .clone()
        .expect("available update digest");
    let job_id = maintenance
        .start("codex", &expected)
        .await
        .expect("start accepted");
    let job = wait_status(&maintenance, &job_id, UpdateJobStatus::Failed).await;
    assert_eq!(
        job.status,
        UpdateJobStatus::Failed,
        "old probe must not claim success"
    );
}

#[tokio::test]
async fn output_above_the_tail_cap_keeps_only_the_bounded_tail() {
    let mut stdout = b"HEAD_MARKER".to_vec();
    stdout.extend(std::iter::repeat_n(b'x', TAIL_CAP + 512));
    stdout.extend_from_slice(b"TAIL_MARKER");

    let provider = FakeProvider::new("codex", "1.0.0", true);
    let lookup = FakeLookup::new();
    lookup.push("codex", Ok("2.0.0".to_owned()));
    let runner = FakeRunner::new(failure(stdout));
    let (maintenance, _) = service(vec![provider], lookup, runner, FakeClock::new());

    let checks = maintenance.check().await;
    let expected = check_for(&checks, "codex")
        .command_digest
        .clone()
        .expect("available update digest");
    let job_id = maintenance
        .start("codex", &expected)
        .await
        .expect("start accepted");
    let job = wait_status(&maintenance, &job_id, UpdateJobStatus::Failed).await;
    assert!(job.output_tail.len() <= TAIL_CAP, "tail exceeded 16 KiB");
    assert!(
        job.output_tail.ends_with("TAIL_MARKER"),
        "newest output must be kept"
    );
    assert!(
        !job.output_tail.contains("HEAD_MARKER"),
        "oldest output must be dropped"
    );
}

#[cfg(unix)]
struct EnvPathGuard(Option<std::ffi::OsString>);

#[cfg(unix)]
impl Drop for EnvPathGuard {
    fn drop(&mut self) {
        if let Some(value) = &self.0 {
            // SAFETY: the test holds the only PATH mutation in this binary and restores it here.
            unsafe {
                std::env::set_var("PATH", value);
            }
        }
    }
}

/// Runner that swaps the `claude` symlink to a newer versioned binary, as the native updater does.
#[cfg(unix)]
struct SymlinkSwapRunner {
    link: std::path::PathBuf,
    target: std::path::PathBuf,
}

#[cfg(unix)]
#[async_trait]
impl UpdateCommandRunner for SymlinkSwapRunner {
    async fn run(&self, program: &str, args: &[String]) -> Result<CommandOutcome, String> {
        assert_eq!(program, "claude");
        assert_eq!(args, ["update".to_owned()]);
        std::fs::remove_file(&self.link).map_err(|error| error.to_string())?;
        std::os::unix::fs::symlink(&self.target, &self.link).map_err(|error| error.to_string())?;
        Ok(success(
            "Current version: 1.0.0\nChecking for updates to latest version…\nUpdating to 2.0.0…\nSuccessfully updated from 1.0.0 to version 2.0.0\n",
        ))
    }
}

#[cfg(unix)]
#[tokio::test]
async fn claude_update_verified_when_update_swaps_symlinked_version() {
    use std::os::unix::fs::PermissionsExt;

    use braid_adapters::claude_cli::ClaudeCliAdapter;
    use braid_adapters::registry::AdapterRegistry;

    let dir = tempfile::tempdir().expect("tempdir");
    let bin = dir.path().join("bin");
    let v1 = dir.path().join("v1");
    let v2 = dir.path().join("v2");
    for path in [&bin, &v1, &v2] {
        std::fs::create_dir_all(path).expect("create version dir");
    }
    for (folder, version) in [(&v1, "1.0.0"), (&v2, "2.0.0")] {
        let script = folder.join("claude");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\ncase \"$1\" in\n--version) echo \"{version} (Claude Code)\" ;;\nauth) echo '{{\"loggedIn\":true}}' ;;\n*) exit 1 ;;\nesac\n"
            ),
        )
        .expect("write claude fixture");
        let mut permissions = std::fs::metadata(&script)
            .expect("claude fixture metadata")
            .permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&script, permissions).expect("make claude fixture executable");
    }
    let link = bin.join("claude");
    std::os::unix::fs::symlink(v1.join("claude"), &link).expect("create first symlink");

    let previous = std::env::var_os("PATH");
    let _guard = EnvPathGuard(previous);
    // SAFETY: this test is the only PATH consumer and mutation in this binary.
    unsafe {
        std::env::set_var("PATH", &bin);
    }

    let registry: Arc<dyn ProviderRegistry> =
        Arc::new(AdapterRegistry::with_providers(vec![Arc::new(
            ClaudeCliAdapter::new(),
        )]));
    let lookup = FakeLookup::new();
    lookup.push("claude", Ok("2.0.0".to_owned()));
    let runner = Arc::new(SymlinkSwapRunner {
        link: link.clone(),
        target: v2.join("claude"),
    });
    let maintenance = ProviderMaintenanceService::new(registry, lookup, runner, FakeClock::new());

    let checks = maintenance.check().await;
    let check = check_for(&checks, "claude");
    assert_eq!(
        check.installed_version.as_deref(),
        Some("1.0.0 (Claude Code)")
    );
    assert_eq!(check.availability, UpdateAvailability::Available);
    let digest = check.command_digest.clone().expect("available digest");

    let job_id = maintenance
        .start("claude", &digest)
        .await
        .expect("start accepted");
    let job = wait_status(&maintenance, &job_id, UpdateJobStatus::Succeeded).await;
    assert_eq!(
        job.status,
        UpdateJobStatus::Succeeded,
        "verified update must succeed even when the updater replaces the symlink target: {}",
        job.output_tail
    );
}

#[tokio::test]
async fn opencode_success_carries_the_restart_advisory() {
    let provider = FakeProvider::new("opencode", "0.5.0", true);
    let slot = provider.version_slot();
    let lookup = FakeLookup::new();
    lookup.push("opencode", Ok("0.6.0".to_owned()));
    let runner = OpenCodeVersionRunner::new(slot);
    let (maintenance, _) = service(vec![provider], lookup, runner.clone(), FakeClock::new());

    let checks = maintenance.check().await;
    let expected = check_for(&checks, "opencode")
        .command_digest
        .clone()
        .expect("available update digest");
    let job_id = maintenance
        .start("opencode", &expected)
        .await
        .expect("start accepted");
    let job = wait_status(&maintenance, &job_id, UpdateJobStatus::Succeeded).await;
    assert_eq!(
        runner
            .calls()
            .iter()
            .filter(|(program, args)| program == "opencode"
                && args.len() == 1
                && args[0] == "upgrade")
            .count(),
        1,
        "the compiled upgrade command must run exactly once"
    );
    assert!(
        job.restart_advisory.is_some(),
        "OpenCode success must advise an application restart"
    );
}

// ---- Latest-version cache and timeout --------------------------------------------------------

#[tokio::test]
async fn latest_lookup_is_reused_within_ten_minutes_and_refetched_afterwards() {
    let provider = FakeProvider::new("codex", "1.0.0", true);
    let lookup = FakeLookup::new();
    lookup.push("codex", Ok("2.0.0".to_owned()));
    lookup.push("codex", Ok("3.0.0".to_owned()));
    let clock = FakeClock::new();
    let (maintenance, _) = service(
        vec![provider],
        lookup.clone(),
        FakeRunner::new(success("ok")),
        clock.clone(),
    );

    let first = maintenance.check().await;
    assert_eq!(
        check_for(&first, "codex").latest_version.as_deref(),
        Some("2.0.0")
    );
    assert_eq!(lookup.calls(), 1);

    clock.advance(Duration::from_secs(9 * 60));
    let cached = maintenance.check().await;
    assert_eq!(
        check_for(&cached, "codex").latest_version.as_deref(),
        Some("2.0.0")
    );
    assert_eq!(
        lookup.calls(),
        1,
        "a lookup inside ten minutes must be reused"
    );

    clock.advance(Duration::from_secs(2 * 60));
    let refreshed = maintenance.check().await;
    assert_eq!(
        check_for(&refreshed, "codex").latest_version.as_deref(),
        Some("3.0.0")
    );
    assert_eq!(lookup.calls(), 2, "a lookup past ten minutes must re-fetch");
}

#[tokio::test]
async fn slow_lookup_is_bounded_by_the_four_second_budget_and_reports_unknown() {
    let provider = FakeProvider::new("codex", "1.0.0", true);
    let lookup = Arc::new(SleepingLookup {
        delay: Duration::from_secs(30),
        calls: AtomicUsize::new(0),
    });
    let (maintenance, _) = service(
        vec![provider],
        lookup.clone(),
        FakeRunner::new(success("ok")),
        FakeClock::new(),
    );

    let started = Instant::now();
    let checks = maintenance.check().await;
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(6),
        "the lookup must be bounded by the four-second budget, took {elapsed:?}"
    );
    assert_eq!(lookup.calls(), 1);
    let c = check_for(&checks, "codex");
    assert_eq!(c.latest_version, None);
    assert_eq!(c.availability, UpdateAvailability::Unknown);
    assert_no_action(c);
}
