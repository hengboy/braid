//! Live provider update maintenance verification against the real network and local CLIs.
//!
//! Every test here is `#[ignore]` and must be invoked only with the live opt-in:
//! `BRAID_LIVE_CLI_SMOKE=1 cargo test -p braid-adapters --test live_provider_update -- --ignored --nocapture`.
//! A missing or unready provider CLI is an explicit failure, never a skip. Starting an update
//! really upgrades the locally installed adapter CLI on this machine.

use std::process::Command as StdCommand;
use std::sync::Arc;
use std::time::Duration;

use braid_adapters::claude_cli::ClaudeCliAdapter;
use braid_adapters::codex::CodexAdapter;
use braid_adapters::maintenance::{
    ProviderMaintenanceService, ProviderUpdateCheck, ProviderUpdateStart, UpdateAvailability,
    UpdateJobStatus,
};
use braid_adapters::opencode::OpenCodeAdapter;
use braid_adapters::registry::AdapterRegistry;
use braid_core::ports::ProviderMaintenance;
use tokio::time::{Instant, sleep, timeout};

const POLL_INTERVAL: Duration = Duration::from_secs(1);
const JOB_DEADLINE: Duration = Duration::from_secs(15 * 60);
/// The registry refresh window is 30s; re-checking codex/claude needs a post-window refresh.
const REGISTRY_REFRESH_WINDOW: Duration = Duration::from_secs(31);
const SUITE_DEADLINE: Duration = Duration::from_secs(45 * 60);

fn require_live_opt_in() {
    match std::env::var("BRAID_LIVE_CLI_SMOKE").as_deref() {
        Ok("1") => {}
        other => panic!(
            "live provider update test disabled (BRAID_LIVE_CLI_SMOKE={other:?}); run: BRAID_LIVE_CLI_SMOKE=1 cargo test -p braid-adapters --test live_provider_update -- --ignored --nocapture"
        ),
    }
}

fn production_service() -> ProviderMaintenanceService {
    let registry = AdapterRegistry::with_providers(vec![
        Arc::new(CodexAdapter::new()),
        Arc::new(ClaudeCliAdapter::new()),
        Arc::new(OpenCodeAdapter::new()),
    ]);
    ProviderMaintenanceService::production(Arc::new(registry))
}

/// Splits a version-bearing string into its first dotted numeric run.
fn parse_version(value: &str) -> Option<Vec<u64>> {
    let bytes = value.as_bytes();
    let start = bytes.iter().position(u8::is_ascii_digit)?;
    let mut segments = Vec::new();
    let mut current = String::new();
    for byte in &bytes[start..] {
        match byte {
            b'0'..=b'9' => current.push(char::from(*byte)),
            b'.' if !current.is_empty() => {
                segments.push(current.parse().ok()?);
                current.clear();
            }
            _ => break,
        }
    }
    if current.is_empty() {
        return None;
    }
    segments.push(current.parse().ok()?);
    (segments.len() > 1).then_some(segments)
}

fn is_newer(candidate: &[u64], baseline: &[u64]) -> bool {
    let length = candidate.len().max(baseline.len());
    for index in 0..length {
        let candidate = candidate.get(index).copied().unwrap_or_default();
        let baseline = baseline.get(index).copied().unwrap_or_default();
        if candidate != baseline {
            return candidate > baseline;
        }
    }
    false
}

fn print_checks(checks: &[ProviderUpdateCheck]) {
    for check in checks {
        eprintln!(
            "[live:update] provider={} installed={:?} latest={:?} availability={:?} command={:?} digest={:?}",
            check.provider_id,
            check.installed_version,
            check.latest_version,
            check.availability,
            check.command,
            check.command_digest
        );
    }
}

fn row<'a>(checks: &'a [ProviderUpdateCheck], provider_id: &str) -> &'a ProviderUpdateCheck {
    checks
        .iter()
        .find(|check| check.provider_id == provider_id)
        .unwrap_or_else(|| {
            panic!(
                "provider {provider_id} missing from update check rows: {:?}",
                checks
                    .iter()
                    .map(|check| check.provider_id.as_str())
                    .collect::<Vec<_>>()
            )
        })
}

/// Asserts a ready provider's row has a consistent availability and version state.
fn assert_consistent_ready_row(check: &ProviderUpdateCheck) -> (Vec<u64>, Vec<u64>) {
    let installed_raw = check
        .installed_version
        .as_deref()
        .unwrap_or_else(|| panic!("{} has no installed version: {check:?}", check.provider_id));
    let latest_raw = check
        .latest_version
        .as_deref()
        .unwrap_or_else(|| panic!("{} has no latest version: {check:?}", check.provider_id));
    let installed = parse_version(installed_raw).unwrap_or_else(|| {
        panic!(
            "{} installed version {installed_raw:?} does not parse",
            check.provider_id
        )
    });
    let latest = parse_version(latest_raw).unwrap_or_else(|| {
        panic!(
            "{} latest version {latest_raw:?} does not parse",
            check.provider_id
        )
    });
    let expected = if is_newer(&latest, &installed) {
        UpdateAvailability::Available
    } else {
        UpdateAvailability::UpToDate
    };
    assert_eq!(
        check.availability, expected,
        "{} availability must match installed={installed:?} latest={latest:?}",
        check.provider_id
    );
    if expected == UpdateAvailability::Available {
        assert!(
            check.command.is_some(),
            "{} available row must carry command: {check:?}",
            check.provider_id
        );
        assert!(
            check.command_digest.is_some(),
            "{} available row must carry command_digest: {check:?}",
            check.provider_id
        );
    }
    (installed, latest)
}

async fn run_check_live() {
    require_live_opt_in();
    let service = production_service();
    let checks = service.check().await;
    print_checks(&checks);

    for provider_id in ["codex", "claude"] {
        let check = row(&checks, provider_id);
        match check.availability {
            UpdateAvailability::Available | UpdateAvailability::UpToDate => {
                assert_consistent_ready_row(check);
            }
            UpdateAvailability::Unsupported => {
                eprintln!(
                    "[live:update] {provider_id} not ready in this host environment; check row: {check:?}"
                );
            }
            UpdateAvailability::Unknown => {
                panic!("{provider_id} update state is Unknown on a live check: {check:?}")
            }
        }
    }

    let opencode = row(&checks, "opencode");
    assert!(
        !matches!(
            opencode.availability,
            UpdateAvailability::Unsupported | UpdateAvailability::Unknown
        ),
        "opencode must be ready for live update verification: {opencode:?}"
    );
    let (_, latest) = assert_consistent_ready_row(opencode);
    assert_eq!(
        latest.first().copied(),
        Some(2),
        "opencode latest must come from the v2 channel: {opencode:?}"
    );
    assert!(
        !is_newer(&[2, 6, 3], &latest),
        "opencode latest {latest:?} must be at least 2.6.3"
    );

    for check in checks
        .iter()
        .filter(|check| check.availability == UpdateAvailability::Available)
    {
        assert!(
            check.command.is_some() && check.command_digest.is_some(),
            "available row must carry command and digest: {check:?}"
        );
    }
}

/// Checks that an unprocessed codex/claude row is either consistent or explicitly not ready.
fn assert_non_opencode_row_settled(check: &ProviderUpdateCheck) {
    match check.availability {
        UpdateAvailability::UpToDate => {
            let (installed, latest) = assert_consistent_ready_row(check);
            assert!(
                !is_newer(&latest, &installed),
                "{} installed {installed:?} must be >= latest {latest:?}",
                check.provider_id
            );
        }
        UpdateAvailability::Unsupported => {
            eprintln!(
                "[live:update] {} not ready in this host environment: {check:?}",
                check.provider_id
            );
        }
        other => panic!(
            "{} must be up_to_date after update processing, got {other:?}: {check:?}",
            check.provider_id
        ),
    }
}

async fn run_install_live() {
    require_live_opt_in();
    let service = production_service();
    let mut last_start_at: Option<Instant> = None;
    let checks = service.check().await;
    print_checks(&checks);

    for provider_id in ["codex", "claude"] {
        let check = row(&checks, provider_id);
        if matches!(
            check.availability,
            UpdateAvailability::Available | UpdateAvailability::UpToDate
        ) {
            assert_consistent_ready_row(check);
        }
    }
    let opencode = row(&checks, "opencode");
    assert!(
        !matches!(
            opencode.availability,
            UpdateAvailability::Unsupported | UpdateAvailability::Unknown
        ),
        "opencode must be ready for live update verification: {opencode:?}"
    );
    assert_consistent_ready_row(opencode);

    let pending: Vec<(String, String)> = checks
        .iter()
        .filter(|check| check.availability == UpdateAvailability::Available)
        .map(|check| {
            let digest = check.command_digest.clone().unwrap_or_else(|| {
                panic!("{} available row has no command_digest", check.provider_id)
            });
            assert!(
                check.command.is_some(),
                "{} available row has no command",
                check.provider_id
            );
            (check.provider_id.clone(), digest)
        })
        .collect();

    if pending.is_empty() {
        eprintln!(
            "[live:update] every provider already current; verifying re-check reports up_to_date"
        );
    } else {
        for (provider_id, digest) in &pending {
            eprintln!("[live:update] starting real update for {provider_id}");
            let start = <ProviderMaintenanceService as ProviderMaintenance>::start(
                &service,
                provider_id,
                digest,
            )
            .await;
            let job_id = match start {
                ProviderUpdateStart::Accepted { job_id } => job_id,
                ProviderUpdateStart::Rejected { reason } => {
                    panic!("{provider_id} update start was rejected: {reason}")
                }
            };
            last_start_at = Some(Instant::now());
            eprintln!("[live:update] {provider_id} job_id={job_id}");

            let deadline = Instant::now() + JOB_DEADLINE;
            let job = loop {
                let job = service
                    .status(&job_id)
                    .await
                    .unwrap_or_else(|| panic!("{provider_id} job {job_id} not found"));
                if job.status != UpdateJobStatus::Running {
                    break job;
                }
                if Instant::now() >= deadline {
                    panic!("{provider_id} job {job_id} did not finish within {JOB_DEADLINE:?}");
                }
                sleep(POLL_INTERVAL).await;
            };
            eprintln!(
                "[live:update] {provider_id} status={:?} restart_advisory={:?} output_tail:\n{}",
                job.status, job.restart_advisory, job.output_tail
            );
            assert_eq!(
                job.status,
                UpdateJobStatus::Succeeded,
                "{provider_id} update job failed: {job:?}"
            );
        }
    }

    // The registry refresh window gates codex/claude summaries after an in-place upgrade, and
    // each start refreshes the registry itself, so wait from the last started update.
    if let Some(started_at) = last_start_at {
        let elapsed = started_at.elapsed();
        if elapsed < REGISTRY_REFRESH_WINDOW {
            sleep(REGISTRY_REFRESH_WINDOW - elapsed).await;
        }
    }
    let after = service.check().await;
    print_checks(&after);

    assert_non_opencode_row_settled(row(&after, "codex"));
    assert_non_opencode_row_settled(row(&after, "claude"));
    let opencode_after = row(&after, "opencode");
    let (installed, latest) = assert_consistent_ready_row(opencode_after);
    assert_eq!(
        opencode_after.availability,
        UpdateAvailability::UpToDate,
        "opencode must be up_to_date after update processing: {opencode_after:?}"
    );
    assert!(
        !is_newer(&latest, &installed),
        "opencode installed {installed:?} must be >= latest {latest:?}"
    );

    let output = StdCommand::new("opencode")
        .arg("--version")
        .output()
        .expect("run opencode --version");
    let version_text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    eprintln!("[live:update] opencode --version => {version_text:?}");
    let installed_opencode = parse_version(&version_text)
        .unwrap_or_else(|| panic!("opencode --version output did not parse: {version_text:?}"));
    let latest_opencode = parse_version(
        row(&after, "opencode")
            .latest_version
            .as_deref()
            .expect("opencode latest version"),
    )
    .expect("opencode latest parses");
    assert!(
        !is_newer(&latest_opencode, &installed_opencode),
        "opencode installed {installed_opencode:?} must be >= latest {latest_opencode:?}"
    );
}

#[tokio::test]
#[ignore = "requires BRAID_LIVE_CLI_SMOKE=1 and real installed agent CLIs"]
async fn provider_update_check_reports_real_versions() {
    timeout(SUITE_DEADLINE, run_check_live())
        .await
        .expect("live provider update check exceeded its time bound");
}

#[tokio::test]
#[ignore = "requires BRAID_LIVE_CLI_SMOKE=1 and real installed agent CLIs"]
async fn provider_update_install_real_clis() {
    timeout(SUITE_DEADLINE, run_install_live())
        .await
        .expect("live provider update install exceeded its time bound");
}
