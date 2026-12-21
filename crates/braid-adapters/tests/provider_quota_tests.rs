//! Deterministic service tests for official-plan provider quota scheduling.
//!
//! The probe and clock are injected so refresh coalescing, immediate manual probes, success
//! schedules, failure backoff, manual failure resets and stale-window retention are proven without
//! touching local CLIs or authentication.

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use braid_adapters::quota::{
    AUTO_REFRESH_SECS, CACHE_TTL_SECS, FAILURE_BACKOFF_SECS, MANUAL_COOLDOWN_SECS,
    ProviderQuotaService, QuotaProbe, QuotaProvider, QuotaReadMode, QuotaReadOutcome,
};
use braid_protocol::http::{ProviderQuotaGroup, ProviderQuotaStatus, ProviderQuotaWindow};

struct FakeProbe {
    clock: Arc<AtomicI64>,
    calls: Mutex<Vec<QuotaProvider>>,
    outcomes: Mutex<HashMap<QuotaProvider, QuotaReadOutcome>>,
}

impl FakeProbe {
    fn new(clock: Arc<AtomicI64>) -> Arc<Self> {
        Arc::new(Self {
            clock,
            calls: Mutex::new(Vec::new()),
            outcomes: Mutex::new(HashMap::new()),
        })
    }

    fn set(&self, provider: QuotaProvider, outcome: QuotaReadOutcome) {
        self.outcomes
            .lock()
            .expect("outcomes lock")
            .insert(provider, outcome);
    }

    fn set_ready(&self, provider: QuotaProvider, remaining: f64) {
        self.set(provider, ready_outcome(provider, remaining));
    }

    fn calls(&self) -> Vec<QuotaProvider> {
        self.calls.lock().expect("calls lock").clone()
    }

    fn clear_calls(&self) {
        self.calls.lock().expect("calls lock").clear();
    }
}

#[async_trait]
impl QuotaProbe for FakeProbe {
    async fn read(&self, provider: QuotaProvider) -> QuotaReadOutcome {
        self.calls.lock().expect("calls lock").push(provider);
        let _now = self.clock.load(Ordering::SeqCst);
        self.outcomes
            .lock()
            .expect("outcomes lock")
            .get(&provider)
            .cloned()
            .unwrap_or_else(|| ready_outcome(provider, 80.0))
    }
}

fn ready_outcome(provider: QuotaProvider, remaining: f64) -> QuotaReadOutcome {
    QuotaReadOutcome {
        status: ProviderQuotaStatus::Ready,
        plan: Some("plus".to_owned()),
        groups: vec![ProviderQuotaGroup {
            id: format!("{}-group", provider.id()),
            name: provider.display_name().to_owned(),
            windows: vec![ProviderQuotaWindow {
                id: "primary".to_owned(),
                window_minutes: Some(300),
                remaining_percent: remaining,
                used_percent: 100.0 - remaining,
                resets_at: Some(1_900_000_000),
                reset_text: None,
                label: None,
            }],
        }],
        message: None,
        hint: None,
        raw_output: Some("raw".to_owned()),
        duration_ms: Some(5),
        exit_code: Some(0),
    }
}

fn error_outcome(message: &str) -> QuotaReadOutcome {
    QuotaReadOutcome {
        status: ProviderQuotaStatus::Error,
        message: Some(message.to_owned()),
        raw_output: Some("stderr".to_owned()),
        duration_ms: Some(7),
        exit_code: Some(1),
        ..QuotaReadOutcome::default()
    }
}

fn service() -> (Arc<AtomicI64>, Arc<FakeProbe>, Arc<ProviderQuotaService>) {
    let clock = Arc::new(AtomicI64::new(1_000_000));
    let probe = FakeProbe::new(clock.clone());
    let clock_handle = clock.clone();
    let clock_fn: Arc<dyn Fn() -> i64 + Send + Sync> =
        Arc::new(move || clock_handle.load(Ordering::SeqCst));
    let probe_dyn: Arc<dyn QuotaProbe> = probe.clone();
    let service = ProviderQuotaService::with_probe(probe_dyn, clock_fn);
    (clock, probe, service)
}

fn snapshot(
    response: &braid_protocol::http::ProviderQuotasResponse,
    provider: QuotaProvider,
) -> &braid_protocol::http::ProviderQuotaSnapshot {
    response
        .snapshots
        .iter()
        .find(|snapshot| snapshot.provider_id == provider.id())
        .expect("snapshot exists")
}

#[tokio::test]
async fn initial_automatic_read_probes_every_supported_provider_in_fixed_order() {
    let (clock, probe, service) = service();
    let response = service.read(QuotaReadMode::Automatic).await;
    assert_eq!(
        probe.calls(),
        vec![
            QuotaProvider::Claude,
            QuotaProvider::Codex,
            QuotaProvider::Antigravity
        ]
    );
    let ids: Vec<&str> = response
        .snapshots
        .iter()
        .map(|snapshot| snapshot.provider_id.as_str())
        .collect();
    assert_eq!(ids, vec!["claude", "codex", "opencode", "antigravity"]);
    assert_eq!(response.generated_at, clock.load(Ordering::SeqCst));
    assert_eq!(response.manual_cooldown_secs, MANUAL_COOLDOWN_SECS);
    assert_eq!(response.auto_refresh_secs, AUTO_REFRESH_SECS);
    assert_eq!(response.cache_ttl_secs, CACHE_TTL_SECS);
    let now = clock.load(Ordering::SeqCst);
    for provider in [
        QuotaProvider::Claude,
        QuotaProvider::Codex,
        QuotaProvider::Antigravity,
    ] {
        let item = snapshot(&response, provider);
        assert_eq!(item.status, ProviderQuotaStatus::Ready);
        assert_eq!(item.updated_at, Some(now));
        assert_eq!(item.last_attempt_at, Some(now));
        assert_eq!(
            item.refresh_allowed_at,
            Some(now + MANUAL_COOLDOWN_SECS * 1000)
        );
        assert_eq!(item.next_refresh_at, Some(now + AUTO_REFRESH_SECS * 1000));
        assert!(!item.stale);
        assert_eq!(item.consecutive_failures, 0);
        assert_eq!(item.source, provider.source());
        assert_eq!(item.display_name, provider.display_name());
        assert_eq!(item.groups.len(), 1);
    }
    let opencode = snapshot(&response, QuotaProvider::OpenCode);
    assert_eq!(opencode.status, ProviderQuotaStatus::Unsupported);
    assert!(opencode.groups.is_empty());
    assert_eq!(opencode.updated_at, None);
    assert_eq!(opencode.refresh_allowed_at, None);
    assert_eq!(opencode.next_refresh_at, None);
    assert_eq!(opencode.consecutive_failures, 0);
    assert!(!opencode.stale);
    assert!(opencode.last_attempt_at.is_some());
}

#[tokio::test]
async fn automatic_reads_do_not_probe_before_the_five_minute_schedule() {
    let (clock, probe, service) = service();
    let start = clock.load(Ordering::SeqCst);
    let first = service.read(QuotaReadMode::Automatic).await;
    assert_eq!(probe.calls().len(), 3);
    let claude = snapshot(&first, QuotaProvider::Claude);
    assert_eq!(claude.next_refresh_at, Some(start + 300_000));

    probe.clear_calls();
    clock.store(start + CACHE_TTL_SECS * 1000, Ordering::SeqCst);
    let cached = service.read(QuotaReadMode::Automatic).await;
    assert!(
        probe.calls().is_empty(),
        "cache TTL alone must not bypass the schedule"
    );
    assert_eq!(
        snapshot(&cached, QuotaProvider::Claude).updated_at,
        Some(start)
    );

    clock.store(start + 299_999, Ordering::SeqCst);
    service.read(QuotaReadMode::Automatic).await;
    assert!(probe.calls().is_empty());

    clock.store(start + 300_000, Ordering::SeqCst);
    let refreshed = service.read(QuotaReadMode::Automatic).await;
    assert_eq!(
        probe.calls(),
        vec![
            QuotaProvider::Claude,
            QuotaProvider::Codex,
            QuotaProvider::Antigravity
        ]
    );
    let now = clock.load(Ordering::SeqCst);
    assert_eq!(
        snapshot(&refreshed, QuotaProvider::Claude).updated_at,
        Some(now)
    );
    assert_eq!(
        snapshot(&refreshed, QuotaProvider::Claude).next_refresh_at,
        Some(now + 300_000)
    );
}

#[tokio::test]
async fn manual_refresh_probes_immediately_inside_the_sixty_second_window() {
    let (clock, probe, service) = service();
    let start = clock.load(Ordering::SeqCst);
    service.read(QuotaReadMode::Automatic).await;
    probe.clear_calls();

    clock.store(start + 30_000, Ordering::SeqCst);
    let single = service
        .read(QuotaReadMode::Manual(Some(QuotaProvider::Claude)))
        .await;
    assert_eq!(probe.calls(), vec![QuotaProvider::Claude]);
    let now = clock.load(Ordering::SeqCst);
    assert_eq!(
        snapshot(&single, QuotaProvider::Claude).updated_at,
        Some(now)
    );
    assert_eq!(
        snapshot(&single, QuotaProvider::Claude).refresh_allowed_at,
        Some(now + 60_000)
    );

    // Manual refresh-all probes every supported provider right away, still inside the window.
    probe.clear_calls();
    clock.store(now + 1_000, Ordering::SeqCst);
    let all = service.read(QuotaReadMode::Manual(None)).await;
    assert_eq!(
        probe.calls(),
        vec![
            QuotaProvider::Claude,
            QuotaProvider::Codex,
            QuotaProvider::Antigravity
        ]
    );
    assert!(!probe.calls().contains(&QuotaProvider::OpenCode));
    let all_now = clock.load(Ordering::SeqCst);
    for provider in [
        QuotaProvider::Claude,
        QuotaProvider::Codex,
        QuotaProvider::Antigravity,
    ] {
        assert_eq!(snapshot(&all, provider).updated_at, Some(all_now));
    }
}

#[tokio::test]
async fn manual_refresh_bypasses_failure_backoff_and_resets_failures() {
    let (clock, probe, service) = service();
    let start = clock.load(Ordering::SeqCst);
    let first = service.read(QuotaReadMode::Automatic).await;
    let ready = snapshot(&first, QuotaProvider::Claude).clone();
    let mut now = ready.next_refresh_at.expect("initial schedule");
    probe.set(
        QuotaProvider::Claude,
        QuotaReadOutcome {
            status: ProviderQuotaStatus::AuthRequired,
            message: Some("not signed in".to_owned()),
            raw_output: Some("auth error".to_owned()),
            duration_ms: Some(3),
            exit_code: Some(1),
            ..QuotaReadOutcome::default()
        },
    );
    for expected_failures in 1..=5_u32 {
        clock.store(now, Ordering::SeqCst);
        let response = service.read(QuotaReadMode::Automatic).await;
        let claude = snapshot(&response, QuotaProvider::Claude);
        assert_eq!(claude.status, ProviderQuotaStatus::AuthRequired);
        assert_eq!(claude.consecutive_failures, expected_failures);
        now = claude.next_refresh_at.expect("backoff scheduled");
    }
    // Claude is now in the ten-minute backoff slot.
    assert_eq!(now, clock.load(Ordering::SeqCst) + 600_000);

    // Manual refresh ignores the long backoff, probes immediately, and resets failures to one.
    probe.clear_calls();
    let manual_now = now - 550_000;
    clock.store(manual_now, Ordering::SeqCst);
    let still_failing = service
        .read(QuotaReadMode::Manual(Some(QuotaProvider::Claude)))
        .await;
    assert_eq!(probe.calls(), vec![QuotaProvider::Claude]);
    let claude = snapshot(&still_failing, QuotaProvider::Claude);
    assert_eq!(claude.status, ProviderQuotaStatus::AuthRequired);
    assert_eq!(claude.consecutive_failures, 1);
    assert_eq!(claude.next_refresh_at, Some(manual_now + 60_000));
    assert_eq!(claude.updated_at, Some(start));
    assert_eq!(claude.groups, ready.groups);
    assert_eq!(claude.plan, ready.plan);
    assert!(claude.stale);

    // A successful manual refresh restores the five-minute schedule and clears stale.
    probe.clear_calls();
    probe.set_ready(QuotaProvider::Claude, 55.0);
    let success_now = manual_now + 1_000;
    clock.store(success_now, Ordering::SeqCst);
    let recovered = service
        .read(QuotaReadMode::Manual(Some(QuotaProvider::Claude)))
        .await;
    assert_eq!(probe.calls(), vec![QuotaProvider::Claude]);
    let claude = snapshot(&recovered, QuotaProvider::Claude);
    assert_eq!(claude.status, ProviderQuotaStatus::Ready);
    assert_eq!(claude.consecutive_failures, 0);
    assert!(!claude.stale);
    assert_eq!(claude.updated_at, Some(success_now));
    assert_eq!(
        claude.next_refresh_at,
        Some(success_now + AUTO_REFRESH_SECS * 1000)
    );
    assert_eq!(claude.groups[0].windows[0].remaining_percent, 55.0);
}

#[tokio::test]
async fn manual_refresh_of_an_unsupported_provider_never_probes() {
    let (_clock, probe, service) = service();
    let response = service
        .read(QuotaReadMode::Manual(Some(QuotaProvider::OpenCode)))
        .await;
    assert!(probe.calls().is_empty());
    let opencode = snapshot(&response, QuotaProvider::OpenCode);
    assert_eq!(opencode.status, ProviderQuotaStatus::Unsupported);
    assert!(opencode.groups.is_empty());
}

#[tokio::test]
async fn failures_back_off_one_two_four_eight_then_ten_minutes() {
    let (clock, probe, service) = service();
    let mut now = clock.load(Ordering::SeqCst);
    probe.set(QuotaProvider::Claude, error_outcome("boom"));
    let mut observed = Vec::new();
    for expected_failures in 1..=6_u32 {
        let response = service.read(QuotaReadMode::Automatic).await;
        let claude = snapshot(&response, QuotaProvider::Claude);
        assert_eq!(claude.status, ProviderQuotaStatus::Error);
        assert_eq!(claude.consecutive_failures, expected_failures);
        assert_eq!(claude.message.as_deref(), Some("boom"));
        assert_eq!(claude.last_attempt_at, Some(now));
        assert_eq!(claude.updated_at, None);
        assert!(!claude.stale);
        assert!(claude.groups.is_empty());
        let next = claude.next_refresh_at.expect("next refresh scheduled");
        assert_eq!(claude.refresh_allowed_at, Some(next));
        let wait_secs = (next - now) / 1000;
        observed.push(wait_secs);
        assert_eq!(
            wait_secs,
            FAILURE_BACKOFF_SECS[((expected_failures - 1) as usize).min(4)]
        );
        now = next;
        clock.store(now, Ordering::SeqCst);
        probe.clear_calls();
    }
    assert_eq!(observed, vec![60, 120, 240, 480, 600, 600]);
    assert_eq!(FAILURE_BACKOFF_SECS, [60, 120, 240, 480, 600]);
}

#[tokio::test]
async fn failures_retain_the_last_successful_groups_and_mark_them_stale() {
    let (clock, probe, service) = service();
    let start = clock.load(Ordering::SeqCst);
    let first = service.read(QuotaReadMode::Automatic).await;
    let ready = snapshot(&first, QuotaProvider::Claude).clone();
    assert_eq!(ready.status, ProviderQuotaStatus::Ready);

    probe.set(QuotaProvider::Claude, error_outcome("rate limited"));
    clock.store(
        ready.next_refresh_at.expect("scheduled") + 1,
        Ordering::SeqCst,
    );
    let now = clock.load(Ordering::SeqCst);
    let failed = service.read(QuotaReadMode::Automatic).await;
    let claude = snapshot(&failed, QuotaProvider::Claude);
    assert_eq!(claude.status, ProviderQuotaStatus::Error);
    assert_eq!(claude.message.as_deref(), Some("rate limited"));
    assert_eq!(claude.groups, ready.groups);
    assert_eq!(claude.plan, ready.plan);
    assert_eq!(claude.updated_at, Some(start));
    assert_eq!(claude.last_attempt_at, Some(now));
    assert!(claude.stale);
    assert_eq!(claude.consecutive_failures, 1);
    assert_eq!(claude.next_refresh_at, Some(now + 60_000));

    // A second failure keeps the same successful snapshot and remains stale.
    clock.store(now + 60_000, Ordering::SeqCst);
    let failed_again = service.read(QuotaReadMode::Automatic).await;
    let claude = snapshot(&failed_again, QuotaProvider::Claude);
    assert_eq!(claude.status, ProviderQuotaStatus::Error);
    assert_eq!(claude.groups, ready.groups);
    assert_eq!(claude.updated_at, Some(start));
    assert!(claude.stale);
    assert_eq!(claude.consecutive_failures, 2);
    assert_eq!(claude.next_refresh_at, Some(now + 60_000 + 120_000));

    // A later success clears stale and replaces the snapshot.
    probe.set_ready(QuotaProvider::Claude, 42.0);
    clock.store(now + 60_000 + 120_000, Ordering::SeqCst);
    let recovered = service.read(QuotaReadMode::Automatic).await;
    let claude = snapshot(&recovered, QuotaProvider::Claude);
    assert_eq!(claude.status, ProviderQuotaStatus::Ready);
    assert!(!claude.stale);
    assert_eq!(claude.consecutive_failures, 0);
    assert_eq!(claude.groups[0].windows[0].remaining_percent, 42.0);
    assert_eq!(claude.updated_at, Some(now + 60_000 + 120_000));
}

#[tokio::test]
async fn unsupported_provider_is_never_probed_by_any_mode() {
    let (clock, probe, service) = service();
    for mode in [
        QuotaReadMode::Automatic,
        QuotaReadMode::Manual(None),
        QuotaReadMode::Manual(Some(QuotaProvider::OpenCode)),
    ] {
        let response = service.read(mode).await;
        assert!(!probe.calls().contains(&QuotaProvider::OpenCode));
        let opencode = snapshot(&response, QuotaProvider::OpenCode);
        assert_eq!(opencode.status, ProviderQuotaStatus::Unsupported);
        assert!(opencode.groups.is_empty());
        assert_eq!(opencode.updated_at, None);
        assert_eq!(opencode.refresh_allowed_at, None);
        assert_eq!(opencode.next_refresh_at, None);
        assert_eq!(opencode.consecutive_failures, 0);
        assert!(!opencode.stale);
        clock.fetch_add(86_400_000, Ordering::SeqCst);
        probe.clear_calls();
    }
}

#[tokio::test]
async fn concurrent_reads_coalesce_behind_one_operation() {
    let (clock, probe, service) = service();
    let start = clock.load(Ordering::SeqCst);
    let (first, second) = tokio::join!(
        service.read(QuotaReadMode::Automatic),
        service.read(QuotaReadMode::Automatic),
    );
    // The first holds the operation lock across its probes; the second then sees fresh records.
    assert_eq!(
        probe.calls(),
        vec![
            QuotaProvider::Claude,
            QuotaProvider::Codex,
            QuotaProvider::Antigravity
        ]
    );
    assert_eq!(
        snapshot(&first, QuotaProvider::Claude).updated_at,
        Some(start)
    );
    assert_eq!(
        snapshot(&second, QuotaProvider::Claude).updated_at,
        Some(start)
    );
}
