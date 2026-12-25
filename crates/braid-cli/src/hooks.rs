//! `braid hooks` administration: list host-level hooks, list the event catalog, check a document,
//! reload a running host, test one event and read recent runs.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use braid_core::runtime::hooks::{
    self, HookCwd, HookEventKind, HookOutcome, HookSpec, load_hooks, parse_hooks,
};
use braid_core::storage::{Storage, StorageConfig};
use clap::Subcommand;
use serde_json::Value;

use crate::client::HostEndpoint;

/// Hook administration actions.
#[derive(Debug, Subcommand)]
pub enum HooksAction {
    /// Print the hooks declared in `<data dir>/hooks.toml`.
    List,
    /// Print the read-only catalog of every hook event, its source and description.
    Events,
    /// Validate a hooks document offline without starting a host.
    Check {
        /// Candidate file to validate, defaulting to `<data dir>/hooks.toml`.
        #[arg(long)]
        file: Option<PathBuf>,
    },
    /// Ask a running local embedded host to re-read and apply `<data dir>/hooks.toml`.
    Reload {
        /// Host base URL, defaulting to the discovered CLI endpoint or `BRAID_HOST_URL`.
        #[arg(long)]
        url: Option<String>,
        /// Bearer credential, defaulting to the discovered CLI credential or `BRAID_TOKEN`.
        #[arg(long)]
        token: Option<String>,
    },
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
        /// Only print deliveries with this outbox status, for example `dead_letter`.
        #[arg(long)]
        status: Option<String>,
    },
}

/// Apply one hook administration command.
pub async fn run_hooks(action: HooksAction, data_dir: &Path) -> Result<()> {
    match action {
        HooksAction::List => list(data_dir),
        HooksAction::Events => events(),
        HooksAction::Check { file } => check(file.as_deref(), data_dir),
        HooksAction::Reload { url, token } => {
            reload(url.as_deref(), token.as_deref(), data_dir).await
        }
        HooksAction::Test { event } => test(&event, data_dir).await,
        HooksAction::Log { limit, status } => log(limit, status.as_deref(), data_dir).await,
    }
}

fn check(file: Option<&Path>, data_dir: &Path) -> Result<()> {
    let path = file
        .map(Path::to_path_buf)
        .unwrap_or_else(|| hooks::hooks_path(data_dir));
    let contents = match std::fs::read_to_string(&path) {
        Ok(contents) => contents,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if file.is_some() {
                bail!("hooks file `{}` does not exist", path.display());
            }
            println!("ok: no hooks configured (`{}` is absent)", path.display());
            return Ok(());
        }
        Err(error) => {
            return Err(error).with_context(|| format!("read `{}`", path.display()));
        }
    };
    let specs = parse_hooks(&contents, &path)
        .with_context(|| format!("`{}` is not a valid hooks document", path.display()))?;
    println!("ok: {} hook(s) in `{}`", specs.len(), path.display());
    Ok(())
}

async fn reload(url: Option<&str>, token: Option<&str>, data_dir: &Path) -> Result<()> {
    let endpoint = HostEndpoint::discover_with_overrides(data_dir, url, token)
        .map_err(|error| anyhow::anyhow!("{}", error.message))?;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(30))
        .build()
        .context("build HTTP client")?;
    let response = client
        .post(format!("{}/api/hooks/reload", endpoint.base_url))
        .bearer_auth(&endpoint.token)
        .send()
        .await
        .context("request hook reload")?;
    let status = response.status();
    let bytes = response
        .bytes()
        .await
        .context("read hook reload response")?;
    if status.is_success() {
        let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        let count = body
            .get("hooks")
            .and_then(Value::as_array)
            .map(Vec::len)
            .unwrap_or(0);
        println!("reloaded {count} hook(s)");
        return Ok(());
    }
    if let Ok(body) = serde_json::from_slice::<Value>(&bytes)
        && let Some(error) = body.get("error").or(Some(&body))
    {
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("request failed");
        bail!("hook reload failed ({status}): {message}");
    }
    bail!(
        "hook reload failed ({status}): {}",
        String::from_utf8_lossy(&bytes).trim()
    );
}

fn list(data_dir: &Path) -> Result<()> {
    let path = hooks::hooks_path(data_dir);
    let specs = load_hooks(&path).with_context(|| format!("read `{}`", path.display()))?;
    if specs.is_empty() {
        println!("no hooks configured in `{}`", path.display());
        return Ok(());
    }
    println!(
        "{:<24} {:<28} {:<32} {:<8} {:<6} COMMAND",
        "ID", "EVENT", "WHEN", "CWD", "STATE"
    );
    for spec in specs {
        let when = spec.when.describe();
        println!(
            "{:<24} {:<28} {:<32} {:<8} {:<6} {}",
            spec.id,
            spec.event.as_str(),
            if when.is_empty() { "-" } else { when.as_str() },
            cwd_label(&spec.cwd),
            if spec.enabled { "on" } else { "off" },
            render_command(&spec)
        );
    }
    Ok(())
}

fn events() -> Result<()> {
    println!("{:<32} {:<10} DESCRIPTION", "EVENT", "SOURCE");
    for entry in hooks::EVENT_CATALOG {
        println!(
            "{:<32} {:<10} {}",
            entry.kind.as_str(),
            entry.source,
            entry.description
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
    let path = hooks::hooks_path(data_dir);
    let specs = load_hooks(&path).with_context(|| format!("read `{}`", path.display()))?;
    let event = hooks::sample_event(kind, None);
    let mut matching = Vec::new();
    let mut skipped = Vec::new();
    for spec in specs {
        if !spec.enabled || !spec.event.matches(kind) {
            continue;
        }
        if spec.when.matches(&event) {
            matching.push(spec);
        } else {
            skipped.push(spec);
        }
    }
    let had_skipped = !skipped.is_empty();
    for spec in skipped {
        println!(
            "skipping hook `{}`: when conditions `{}` do not match the sample `{}` payload",
            spec.id,
            spec.when.describe(),
            kind.as_str()
        );
    }
    if matching.is_empty() {
        if had_skipped {
            println!(
                "no enabled hooks match `{}` with its sample payload",
                kind.as_str()
            );
        } else {
            println!("no enabled hooks subscribe to `{}`", kind.as_str());
        }
        return Ok(());
    }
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

async fn log(limit: usize, status: Option<&str>, data_dir: &Path) -> Result<()> {
    let storage = Storage::open(StorageConfig {
        data_dir: data_dir.to_path_buf(),
        ..StorageConfig::default()
    })
    .await
    .context("open host storage")?;
    let records = hooks::list_hook_runs_with_status(&storage, limit, status)
        .await
        .context("read hook deliveries")?;
    if records.is_empty() {
        match status {
            Some(status) => println!("no hook deliveries recorded with status `{status}` yet"),
            None => println!("no hook deliveries recorded yet"),
        }
        return Ok(());
    }
    println!(
        "{:<24} {:<28} {:<12} {:<10} {:<6} {:<6} EVENT ID",
        "ID", "EVENT", "STATUS", "RETRIES", "TIME", "UPDATED"
    );
    for record in records {
        println!(
            "{:<24} {:<28} {:<12} {:<10} {:<6} {:<6} {}",
            record.hook_id,
            record.event,
            record.status,
            record.retry_count,
            record.created_at,
            record.updated_at,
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
