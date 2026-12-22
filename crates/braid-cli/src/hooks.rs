//! `braid hooks` administration: list host-level hooks, test one event and read recent runs.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use braid_core::runtime::hooks::{self, HookCwd, HookEventKind, HookOutcome, HookSpec, load_hooks};
use braid_core::storage::{Storage, StorageConfig};
use clap::Subcommand;

/// Hook administration actions.
#[derive(Debug, Subcommand)]
pub enum HooksAction {
    /// Print the hooks declared in `<data dir>/hooks.toml`.
    List,
    /// Run every hook subscribed to one event with a synthetic payload.
    Test {
        /// Dotted event name, for example `approval.waiting`.
        event: String,
    },
    /// Print recent hook deliveries from the outbox.
    Log {
        /// Maximum rows to print.
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
}

/// Apply one hook administration command.
pub async fn run_hooks(action: HooksAction, data_dir: &Path) -> Result<()> {
    match action {
        HooksAction::List => list(data_dir),
        HooksAction::Test { event } => test(&event, data_dir).await,
        HooksAction::Log { limit } => log(limit, data_dir).await,
    }
}

fn list(data_dir: &Path) -> Result<()> {
    let path = data_dir.join("hooks.toml");
    let specs = load_hooks(&path).with_context(|| format!("read `{}`", path.display()))?;
    if specs.is_empty() {
        println!("no hooks configured in `{}`", path.display());
        return Ok(());
    }
    println!(
        "{:<24} {:<28} {:<8} {:<6} COMMAND",
        "ID", "EVENT", "CWD", "STATE"
    );
    for spec in specs {
        println!(
            "{:<24} {:<28} {:<8} {:<6} {}",
            spec.id,
            spec.event.as_str(),
            cwd_label(&spec.cwd),
            if spec.enabled { "on" } else { "off" },
            render_command(&spec)
        );
    }
    Ok(())
}

async fn test(event: &str, data_dir: &Path) -> Result<()> {
    let kind = HookEventKind::ALL
        .into_iter()
        .find(|kind| kind.as_str() == event)
        .with_context(|| {
            let known = HookEventKind::ALL
                .iter()
                .map(|kind| kind.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            format!("unknown hook event `{event}`; expected one of: {known}")
        })?;
    let path = data_dir.join("hooks.toml");
    let specs = load_hooks(&path).with_context(|| format!("read `{}`", path.display()))?;
    let matching: Vec<HookSpec> = specs
        .into_iter()
        .filter(|spec| spec.enabled && spec.event == kind)
        .collect();
    if matching.is_empty() {
        println!("no enabled hooks subscribe to `{}`", kind.as_str());
        return Ok(());
    }
    let event = hooks::sample_event(kind, None);
    let payload = serde_json::to_string_pretty(&event).context("encode sample event")?;
    println!("event payload:\n{payload}\n");
    let mut failed = false;
    for spec in matching {
        let cwd = test_cwd(&spec, data_dir)?;
        println!(
            "running `{}` in `{}` (timeout {}s)",
            render_command(&spec),
            cwd.display(),
            spec.timeout.as_secs()
        );
        match hooks::run_hook_command(&spec, &event, &cwd, &braid_core::proxy::ProxyEnv::default())
            .await
        {
            Ok(outcome) => {
                print_outcome(&outcome);
                failed |= !outcome.success();
            }
            Err(error) => {
                println!("  failed: {error}");
                failed = true;
            }
        }
    }
    if failed {
        bail!("one or more hooks failed");
    }
    Ok(())
}

async fn log(limit: usize, data_dir: &Path) -> Result<()> {
    let storage = Storage::open(StorageConfig {
        data_dir: data_dir.to_path_buf(),
        ..StorageConfig::default()
    })
    .await
    .context("open host storage")?;
    let records = hooks::list_hook_runs(&storage, limit)
        .await
        .context("read hook deliveries")?;
    if records.is_empty() {
        println!("no hook deliveries recorded yet");
        return Ok(());
    }
    println!(
        "{:<24} {:<28} {:<12} {:<10} {:<6} EVENT ID",
        "ID", "EVENT", "STATUS", "RETRIES", "TIME"
    );
    for record in records {
        println!(
            "{:<24} {:<28} {:<12} {:<10} {:<6} {}",
            record.hook_id,
            record.event,
            record.status,
            record.retry_count,
            record.created_at,
            record.event_id
        );
    }
    Ok(())
}

fn test_cwd(spec: &HookSpec, data_dir: &Path) -> Result<PathBuf> {
    let cwd = match &spec.cwd {
        HookCwd::Host | HookCwd::Thread => data_dir.to_path_buf(),
        HookCwd::Path(path) => path.clone(),
    };
    if !cwd.is_dir() {
        bail!(
            "hook `{}` cwd `{}` is not a directory",
            spec.id,
            cwd.display()
        );
    }
    Ok(cwd)
}

fn cwd_label(cwd: &HookCwd) -> &'static str {
    match cwd {
        HookCwd::Host => "host",
        HookCwd::Thread => "thread",
        HookCwd::Path(_) => "path",
    }
}

fn render_command(spec: &HookSpec) -> String {
    let mut command = spec.command.clone();
    for arg in &spec.args {
        command.push(' ');
        command.push_str(arg);
    }
    command
}

fn print_outcome(outcome: &HookOutcome) {
    println!(
        "  status {:?} in {}ms",
        outcome.status,
        outcome.duration.as_millis()
    );
    if !outcome.stdout.trim().is_empty() {
        println!("  stdout:\n{}", indent(&outcome.stdout));
    }
    if !outcome.stderr.trim().is_empty() {
        println!("  stderr:\n{}", indent(&outcome.stderr));
    }
}

fn indent(text: &str) -> String {
    text.lines()
        .map(|line| format!("    {line}"))
        .collect::<Vec<_>>()
        .join("\n")
}
