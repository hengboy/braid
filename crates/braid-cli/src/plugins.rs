//! `braid plugin` administration: strict offline validation of a local package or catalog,
//! offline authoring helpers (`release-entry`, `inspect`, `create`) and marketplace or lifecycle
//! actions proxied to a running host's `/api/plugins` surface. Offline commands never touch host
//! discovery or HTTP, so they work with no host running.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, anyhow, bail};
use clap::Subcommand;
use serde_json::{Value, json};

use braid_plugins::identity_segment_valid;
use braid_plugins::validate::resolve_extracted_root;
use braid_protocol::plugin::PluginValidationReport;

use crate::client::{CliError, HostEndpoint, Http, segment};

/// Plugin administration actions.
#[derive(Debug, Subcommand)]
pub enum PluginAction {
    /// Validate a local plugin directory, archive or `braid-catalog.json` offline.
    Validate {
        /// Plugin directory, archive or catalog file to validate.
        path: PathBuf,
    },
    /// List installed and marketplace-available plugins from a running host.
    List,
    /// Install a plugin from a catalog id, local directory or archive.
    Install {
        /// Catalog plugin id or path to a local directory or archive.
        target: String,
        /// Confirm activating a plugin whose update expands its capabilities.
        #[arg(long)]
        approve_access_growth: bool,
    },
    /// Hot-enable an installed plugin without restarting the host.
    Enable {
        /// Qualified plugin key, for example `braid.workspace-notes`.
        key: String,
    },
    /// Hot-disable an installed plugin without restarting the host.
    Disable {
        /// Qualified plugin key, for example `braid.workspace-notes`.
        key: String,
    },
    /// Hot-update an installed plugin from its catalog source.
    Update {
        /// Qualified plugin key, for example `braid.workspace-notes`.
        key: String,
        /// Confirm updating a plugin whose new version expands its capabilities.
        #[arg(long)]
        approve_access_growth: bool,
    },
    /// Roll an installed plugin back to its retained previous version.
    Rollback {
        /// Qualified plugin key, for example `braid.workspace-notes`.
        key: String,
    },
    /// Uninstall a plugin from a running host.
    Remove {
        /// Qualified plugin key, for example `braid.workspace-notes`.
        key: String,
        /// Also delete the plugin's scoped runtime data.
        #[arg(long)]
        purge_data: bool,
    },
    /// Print a catalog release entry for the committed HEAD tree of a plugin directory.
    ReleaseEntry {
        /// Plugin directory inside a Git repository.
        dir: PathBuf,
        /// Print only a clean JSON document containing `path` and `release`.
        #[arg(long)]
        json: bool,
    },
    /// Validate a local plugin offline and print its identity, hash and manifest as JSON.
    Inspect {
        /// Plugin directory or archive to inspect.
        path: PathBuf,
    },
    /// Create a new valid plugin package from a starter template.
    Create {
        /// Target plugin directory (must be empty or absent).
        dir: PathBuf,
        /// Starter template: `declarative`, `sandboxed-ui`, `sidecar` or `data`.
        #[arg(long, default_value = "declarative")]
        template: String,
        /// Plugin id (defaults to the folder name slug).
        #[arg(long)]
        id: Option<String>,
        /// Display name (defaults to the title-cased id).
        #[arg(long)]
        name: Option<String>,
        /// Publisher namespace (defaults to `local`).
        #[arg(long)]
        publisher: Option<String>,
    },
}

/// Apply one plugin administration command and return its process exit code.
pub async fn run(action: PluginAction, data_dir: &Path) -> Result<i32> {
    match action {
        PluginAction::Validate { path } => {
            let (output, code) = validate_output(&path);
            print!("{output}");
            Ok(code)
        }
        PluginAction::ReleaseEntry { dir, json } => release_entry_output(&dir, json),
        PluginAction::Inspect { path } => inspect_output(&path),
        PluginAction::Create {
            dir,
            template,
            id,
            name,
            publisher,
        } => {
            create_plugin(&dir, &template, id, name, publisher, true)?;
            Ok(0)
        }
        action => Ok(emit(execute(action, data_dir).await)),
    }
}

fn emit(result: Result<Value, CliError>) -> i32 {
    match result {
        Ok(value) => {
            let envelope = json!({ "ok": true, "result": value });
            println!(
                "{}",
                serde_json::to_string_pretty(&envelope).unwrap_or_default()
            );
            0
        }
        Err(error) => {
            eprintln!("error: {}: {}", error.code, error.message);
            1
        }
    }
}

async fn execute(action: PluginAction, data_dir: &Path) -> Result<Value, CliError> {
    let endpoint = HostEndpoint::discover(data_dir)?;
    let http = Http::new(endpoint)?;
    match action {
        PluginAction::Validate { .. }
        | PluginAction::ReleaseEntry { .. }
        | PluginAction::Inspect { .. }
        | PluginAction::Create { .. } => Err(CliError::new(
            "invalid_state",
            "this plugin command runs offline and never contacts a host",
        )),
        PluginAction::List => http.get("/api/plugins").await,
        PluginAction::Install {
            target,
            approve_access_growth,
        } => {
            let kind = install_source_kind(&target);
            http.post(
                "/api/plugins/install",
                Some(json!({
                    "source": { "kind": kind, "location": target },
                    "approve_access_growth": approve_access_growth,
                })),
            )
            .await
        }
        PluginAction::Enable { key } => {
            http.post(&format!("/api/plugins/{}/enable", segment(&key)), None)
                .await
        }
        PluginAction::Disable { key } => {
            http.post(&format!("/api/plugins/{}/disable", segment(&key)), None)
                .await
        }
        PluginAction::Update {
            key,
            approve_access_growth,
        } => {
            http.post(
                &format!("/api/plugins/{}/update", segment(&key)),
                Some(json!({ "approve_access_growth": approve_access_growth })),
            )
            .await
        }
        PluginAction::Rollback { key } => {
            http.post(&format!("/api/plugins/{}/rollback", segment(&key)), None)
                .await
        }
        PluginAction::Remove { key, purge_data } => {
            http.delete(&format!(
                "/api/plugins/{}?purge_data={purge_data}",
                segment(&key)
            ))
            .await
        }
    }
}

/// Whether an install target names a local path or a catalog plugin id.
fn install_source_kind(target: &str) -> &'static str {
    let looks_like_path = Path::new(target).exists()
        || target.contains('/')
        || target.contains('\\')
        || target.starts_with('.');
    if looks_like_path {
        "local-path"
    } else {
        "catalog"
    }
}

/// Whether the path points at a catalog document rather than a plugin package.
fn is_catalog_target(path: &Path) -> bool {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(_) => return false,
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return false;
    }
    if path.file_name().and_then(|name| name.to_str()) == Some("braid-catalog.json") {
        return true;
    }
    if meta.len() > 16 * 1024 * 1024 {
        return false;
    }
    let Ok(raw) = fs::read_to_string(path) else {
        return false;
    };
    matches!(
        serde_json::from_str::<Value>(&raw),
        Ok(Value::Object(map))
            if map.get("schema").and_then(Value::as_str) == Some("braid-catalog")
    )
}

fn render_validation(report: &PluginValidationReport) -> (String, i32) {
    let mut output = String::new();
    for check in &report.checks {
        let status = if check.passed { "ok" } else { "fail" };
        let _ = writeln!(output, "{status}: {}: {}", check.code, check.message);
    }
    if let Some(key) = report.qualified_key.as_deref() {
        let _ = writeln!(output, "qualified_key: {key}");
    }
    if let Some(version) = report.version.as_deref() {
        let _ = writeln!(output, "version: {version}");
    }
    if let Some(hash) = report.content_hash.as_deref() {
        let _ = writeln!(output, "content_hash: {hash}");
    }
    let _ = writeln!(output, "valid: {}", report.valid);
    let code = if report.valid { 0 } else { 1 };
    (output, code)
}

/// Validate one local package or catalog offline and render its itemized checks plus summary.
fn validate_output(path: &Path) -> (String, i32) {
    let report = if is_catalog_target(path) {
        braid_plugins::validate_catalog_file(path)
    } else {
        braid_plugins::validate_plugin_path(path)
    };
    render_validation(&report)
}

/// Run a local `git` command and return trimmed stdout.
fn run_git(dir: Option<&Path>, args: &[&str]) -> Result<String> {
    let mut command = Command::new("git");
    if let Some(dir) = dir {
        command.current_dir(dir);
    }
    command.args(args).env("GIT_TERMINAL_PROMPT", "0");
    let output = command
        .output()
        .with_context(|| format!("cannot run git {}", args.join(" ")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        let detail = if stderr.is_empty() {
            output.status.to_string()
        } else {
            stderr
        };
        bail!("git {} failed: {detail}", args.join(" "));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

struct GitWorktreeGuard {
    repo: PathBuf,
    path: PathBuf,
}

impl Drop for GitWorktreeGuard {
    fn drop(&mut self) {
        let _ = Command::new("git")
            .current_dir(&self.repo)
            .args(["worktree", "remove", "--force"])
            .arg(&self.path)
            .output();
        let _ = Command::new("git")
            .current_dir(&self.repo)
            .args(["worktree", "prune"])
            .output();
    }
}

struct ReleaseEntryDocument {
    path: String,
    release: Value,
}

fn build_release_entry(dir: &Path) -> Result<Result<ReleaseEntryDocument, PluginValidationReport>> {
    if !dir.is_dir() {
        bail!("plugin directory {} does not exist", dir.display());
    }
    let repo_root = PathBuf::from(run_git(Some(dir), &["rev-parse", "--show-toplevel"])?);
    let prefix = run_git(Some(dir), &["rev-parse", "--show-prefix"])?;
    let prefix = prefix.trim_end_matches('/').to_owned();
    let commit = run_git(
        Some(&repo_root),
        &["rev-parse", "--verify", "HEAD^{commit}"],
    )?;
    let status_path = if prefix.is_empty() {
        "."
    } else {
        prefix.as_str()
    };
    let status = run_git(
        Some(&repo_root),
        &["status", "--porcelain", "--", status_path],
    )?;
    if !status.trim().is_empty() {
        eprintln!(
            "warning: uncommitted changes under {status_path} are not included in the release entry"
        );
    }

    let temp = tempfile::tempdir()?;
    let tree = temp.path().join("tree");
    let tree_arg = tree.to_string_lossy().to_string();
    run_git(
        Some(&repo_root),
        &["worktree", "add", "--detach", &tree_arg, &commit],
    )?;
    let _guard = GitWorktreeGuard {
        repo: repo_root.clone(),
        path: tree.clone(),
    };
    let root = if prefix.is_empty() {
        tree.clone()
    } else {
        tree.join(&prefix)
    };
    let report = braid_plugins::validate_plugin_directory(&root);
    if !report.valid {
        return Ok(Err(report));
    }
    let manifest = braid_plugins::load_validated_manifest(&root)?;
    let content_hash = report
        .content_hash
        .clone()
        .ok_or_else(|| anyhow!("validated tree has no content hash"))?;
    let engines = manifest.engines.braid.trim();
    let minimum_braid = engines.strip_prefix(">=").unwrap_or(engines).trim();
    let capabilities: Vec<String> = manifest
        .capabilities
        .iter()
        .map(|capability| capability.as_str().to_owned())
        .collect();
    let release = json!({
        "version": manifest.version,
        "commit": commit,
        "contentHash": content_hash,
        "execution": manifest.execution.as_str(),
        "minimumBraid": minimum_braid,
        "capabilities": capabilities,
    });
    Ok(Ok(ReleaseEntryDocument {
        path: prefix,
        release,
    }))
}

fn release_entry_output(dir: &Path, json_only: bool) -> Result<i32> {
    match build_release_entry(dir)? {
        Err(report) => {
            let (output, code) = render_validation(&report);
            print!("{output}");
            Ok(code)
        }
        Ok(document) => {
            if json_only {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "path": document.path,
                        "release": document.release,
                    }))?
                );
            } else {
                if !document.path.is_empty() {
                    println!("source.path: {}", document.path);
                }
                println!("{}", serde_json::to_string_pretty(&document.release)?);
            }
            Ok(0)
        }
    }
}

fn build_inspect_document(path: &Path) -> Result<Result<Value, PluginValidationReport>> {
    let report = braid_plugins::validate_plugin_path(path);
    if !report.valid {
        return Ok(Err(report));
    }
    let meta = fs::symlink_metadata(path)?;
    let manifest = if meta.is_dir() {
        braid_plugins::load_validated_manifest(path)?
    } else {
        let temp = tempfile::tempdir()?;
        braid_plugins::extract_archive_to(path, temp.path())?;
        let root = resolve_extracted_root(temp.path());
        braid_plugins::load_validated_manifest(&root)?
    };
    Ok(Ok(json!({
        "qualified_key": report.qualified_key,
        "version": report.version,
        "execution": report.execution,
        "content_hash": report.content_hash,
        "manifest": manifest,
    })))
}

fn inspect_output(path: &Path) -> Result<i32> {
    match build_inspect_document(path)? {
        Err(report) => {
            let (output, code) = render_validation(&report);
            print!("{output}");
            Ok(code)
        }
        Ok(value) => {
            println!("{}", serde_json::to_string_pretty(&value)?);
            Ok(0)
        }
    }
}

fn slug_from_dir(dir: &Path) -> String {
    let raw = dir
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    let mut slug = String::new();
    for character in raw.chars() {
        let lower = character.to_ascii_lowercase();
        if lower.is_ascii_lowercase() || lower.is_ascii_digit() {
            slug.push(lower);
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = slug.trim_matches('-').to_owned();
    let mut truncated = slug.chars().take(48).collect::<String>();
    while truncated.ends_with('-') {
        truncated.pop();
    }
    truncated
}

fn title_case_slug(slug: &str) -> String {
    slug.split('-')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn create_plugin(
    dir: &Path,
    template: &str,
    id: Option<String>,
    name: Option<String>,
    publisher: Option<String>,
    print_confirmation: bool,
) -> Result<()> {
    if !matches!(
        template,
        "declarative" | "sandboxed-ui" | "sidecar" | "data"
    ) {
        bail!("unknown template `{template}`; expected declarative, sandboxed-ui, sidecar or data");
    }
    if let Ok(meta) = fs::symlink_metadata(dir) {
        if meta.file_type().is_symlink() {
            bail!("target {} must not be a symlink", dir.display());
        }
        if !meta.is_dir() {
            bail!("target {} is not a directory", dir.display());
        }
        let entries: Vec<_> = fs::read_dir(dir)?
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name())
            .filter(|name| name != ".git")
            .collect();
        if !entries.is_empty() {
            bail!("target directory {} is not empty", dir.display());
        }
    }
    let id = id.unwrap_or_else(|| slug_from_dir(dir));
    if !identity_segment_valid(&id) {
        bail!("plugin id `{id}` must match ^[a-z0-9][a-z0-9-]{{1,47}}$; pass --id explicitly");
    }
    let publisher = publisher.unwrap_or_else(|| "local".to_owned());
    if !identity_segment_valid(&publisher) {
        bail!("publisher `{publisher}` must match ^[a-z0-9][a-z0-9-]{{1,47}}$");
    }
    let name = name.unwrap_or_else(|| title_case_slug(&id));
    let description = format!("{name} plugin");
    let engines = format!(">={}", braid_plugins::host_version());

    let mut contributes = json!({});
    let mut capabilities: Vec<&str> = Vec::new();
    let mut main: Option<&str> = None;
    let mut extra_files: Vec<(String, String)> = Vec::new();

    match template {
        "declarative" => {
            capabilities.push("settings:own");
            contributes = json!({
                "settings": [{
                    "key": "greeting",
                    "title": "Greeting",
                    "description": "Message returned by this plugin.",
                    "type": "string",
                    "default": "Hello"
                }],
                "settingsSections": [{
                    "id": id.clone(),
                    "title": name.clone(),
                    "description": "Configure this plugin.",
                    "mode": "form"
                }]
            });
        }
        "data" => {
            contributes = json!({
                "skills": [{
                    "name": format!("/{id}"),
                    "description": format!("Use the {name} data assets.")
                }]
            });
        }
        "sandboxed-ui" => {
            capabilities.push("settings:own");
            contributes = json!({
                "panels": [{
                    "id": "main",
                    "title": name.clone(),
                    "ui": "components",
                    "entry": "ui/panel.json"
                }],
                "settings": [{
                    "key": "heading",
                    "title": "Heading",
                    "description": "Heading shown in the panel.",
                    "type": "string",
                    "default": name.clone(),
                }],
                "settingsSections": [{
                    "id": id.clone(),
                    "title": name.clone(),
                    "description": "Configure this plugin.",
                    "mode": "form"
                }]
            });
            extra_files.push((
                "ui/panel.json".to_owned(),
                serde_json::to_string_pretty(&json!({
                    "kind": "stack",
                    "id": format!("{id}-root"),
                    "label": name.clone(),
                    "children": [{
                        "kind": "text",
                        "id": format!("{id}-intro"),
                        "text": format!("{name} is ready."),
                        "children": []
                    }]
                }))?,
            ));
        }
        "sidecar" => {
            capabilities.push("settings:own");
            main = Some("bin/sidecar.mjs");
            contributes = json!({
                "panels": [{
                    "id": "main",
                    "title": name.clone(),
                    "ui": "components",
                    "entry": "ui/panel.json"
                }],
                "settings": [{
                    "key": "greeting",
                    "title": "Greeting",
                    "description": "Message returned by this plugin.",
                    "type": "string",
                    "default": "Hello"
                }],
                "settingsSections": [{
                    "id": id.clone(),
                    "title": name.clone(),
                    "description": "Configure this plugin.",
                    "mode": "form"
                }],
                "commands": [{
                    "id": format!("{id}.ping"),
                    "title": "Ping"
                }]
            });
            extra_files.push((
                "ui/panel.json".to_owned(),
                "{\"kind\":\"text\",\"text\":\"Sidecar panel\"}\n".to_owned(),
            ));
            extra_files.push((
                "bin/sidecar.mjs".to_owned(),
                sidecar_template_script(&name, &id),
            ));
        }
        _ => unreachable!("template validated above"),
    }

    let mut manifest = json!({
        "schema": "braid-plugin",
        "id": id.clone(),
        "publisher": publisher,
        "name": name.clone(),
        "version": "0.1.0",
        "description": description.clone(),
        "execution": template,
        "engines": { "braid": engines },
        "capabilities": capabilities,
        "contributes": contributes,
    });
    if let Some(main) = main {
        manifest["main"] = json!(main);
    }

    fs::create_dir_all(dir)?;
    fs::write(
        dir.join("braid-plugin.json"),
        format!("{}\n", serde_json::to_string_pretty(&manifest)?),
    )?;
    fs::write(
        dir.join("README.md"),
        format!("# {name}\n\n{description}\n"),
    )?;
    for (relative, content) in extra_files {
        let path = dir.join(&relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&path, content)?;
        if relative == "bin/sidecar.mjs" {
            make_executable(&path)?;
        }
    }

    let report = braid_plugins::validate_plugin_directory(dir);
    if !report.valid {
        let (output, _) = render_validation(&report);
        bail!("generated plugin failed validation:\n{output}");
    }
    if print_confirmation {
        println!("created {} plugin at {}", template, dir.display());
    }
    Ok(())
}

fn sidecar_template_script(name: &str, id: &str) -> String {
    format!(
        r#"#!/usr/bin/env node
// Minimal Braid NDJSON sidecar responder generated for {name}.
import readline from "node:readline";

const rl = readline.createInterface({{ input: process.stdin, crlfDelay: Infinity }});

function send(message) {{
  process.stdout.write(`${{JSON.stringify(message)}}\n`);
}}

rl.on("line", (line) => {{
  const trimmed = line.trim();
  if (!trimmed) return;
  let message;
  try {{
    message = JSON.parse(trimmed);
  }} catch {{
    return;
  }}
  if (message.method === undefined || message.id === undefined || message.id === null) {{
    return;
  }}
  let result;
  switch (message.method) {{
    case "activate":
      result = {{ ok: true, capabilities_ack: ["settings:own"] }};
      break;
    case "panel.render":
      result = {{
        title: "{name}",
        nodes: [
          {{
            kind: "text",
            id: "{id}-intro",
            text: "Hello from {name}.",
            children: [],
          }},
        ],
      }};
      break;
    case "panel.action":
      result = {{ ok: true, message: null, nodes: null, close_dialog: false }};
      break;
    case "command.invoke":
      result = {{
        ok: true,
        message: "pong",
        result: {{ command_id: message.params?.command_id ?? null }},
        close_dialog: false,
      }};
      break;
    case "deactivate":
      send({{ jsonrpc: "2.0", id: message.id, result: {{ ok: true }} }});
      process.exit(0);
      break;
    default:
      result = {{ ok: true }};
  }}
  send({{ jsonrpc: "2.0", id: message.id, result }});
}});
"#
    )
}

#[cfg(unix)]
fn make_executable(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mut permissions = fs::metadata(path)?.permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(path, permissions)?;
    Ok(())
}

#[cfg(not(unix))]
fn make_executable(_path: &Path) -> Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        PluginAction, build_inspect_document, build_release_entry, create_plugin, inspect_output,
        install_source_kind, release_entry_output, run, validate_output,
    };
    use serde_json::json;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    fn temp_plugin_dir(temp: &tempfile::TempDir, name: &str) -> PathBuf {
        let dir = temp.path().join(name);
        let template = if name.contains("sidecar") {
            "sidecar"
        } else {
            "declarative"
        };
        create_plugin(&dir, template, None, None, None, false).expect("create plugin");
        dir
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .current_dir(dir)
            .args(args)
            .env("GIT_AUTHOR_NAME", "Braid Test")
            .env("GIT_AUTHOR_EMAIL", "braid@example.test")
            .env("GIT_COMMITTER_NAME", "Braid Test")
            .env("GIT_COMMITTER_EMAIL", "braid@example.test")
            .output()
            .expect("run git");
        assert!(
            output.status.success(),
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    #[test]
    fn classifies_catalog_ids_and_local_paths() {
        assert_eq!(install_source_kind("braid.agent-team"), "catalog");
        assert_eq!(install_source_kind("fixtures/agent-team"), "local-path");
        assert_eq!(install_source_kind("./agent-team"), "local-path");
        assert_eq!(install_source_kind("C:\\plugins\\agent-team"), "local-path");
    }

    #[tokio::test]
    async fn validate_accepts_created_plugin_offline() {
        let temp = tempfile::tempdir().expect("create temp dir");
        let plugin = temp_plugin_dir(&temp, "notes");
        let data_dir = tempfile::tempdir().expect("create data dir");
        let code = run(PluginAction::Validate { path: plugin }, data_dir.path())
            .await
            .expect("validation runs offline");
        assert_eq!(code, 0);
    }

    #[tokio::test]
    async fn validate_rejects_invalid_directory() {
        let data_dir = tempfile::tempdir().expect("create data dir");
        let empty_plugin = tempfile::tempdir().expect("create empty plugin dir");
        let code = run(
            PluginAction::Validate {
                path: empty_plugin.path().to_path_buf(),
            },
            data_dir.path(),
        )
        .await
        .expect("validation runs offline");
        assert_eq!(code, 1);
    }

    #[test]
    fn validation_output_items_checks_and_summary() {
        let temp = tempfile::tempdir().expect("create temp dir");
        let plugin = temp_plugin_dir(&temp, "notes");
        let (output, code) = validate_output(&plugin);
        assert_eq!(code, 0);
        assert!(output.contains("ok: manifest_strict: "));
        assert!(output.contains("ok: tree_safety_hash: "));
        assert!(output.contains("qualified_key: local.notes"));
        assert!(output.contains("version: 0.1.0"));
        assert!(output.contains("content_hash: "));
        assert!(output.contains("valid: true"));
    }

    #[tokio::test]
    async fn create_templates_pass_validation_and_refuse_non_empty_dirs() {
        let temp = tempfile::tempdir().unwrap();
        for template in ["declarative", "sandboxed-ui", "sidecar", "data"] {
            let dir = temp.path().join(format!("{template}-demo"));
            create_plugin(&dir, template, None, None, None, false).unwrap();
            let report = braid_plugins::validate_plugin_directory(&dir);
            assert!(report.valid, "template {template}: {:?}", report.checks);
        }
        let non_empty = temp.path().join("non-empty");
        fs::create_dir_all(non_empty.join(".git")).unwrap();
        create_plugin(
            &non_empty,
            "declarative",
            Some("non-empty".into()),
            None,
            None,
            false,
        )
        .expect(".git alone is allowed");
        let refusal = create_plugin(
            &non_empty,
            "declarative",
            Some("non-empty".into()),
            None,
            None,
            false,
        );
        assert!(refusal.is_err());
    }

    #[test]
    fn validate_accepts_strict_catalog_and_reports_catalog_failures() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("catalog-repo");
        fs::create_dir_all(&dir).unwrap();
        let plugin_dir = dir.join("plugins/demo");
        create_plugin(
            &plugin_dir,
            "declarative",
            Some("demo".into()),
            Some("Demo".into()),
            Some("acme".into()),
            false,
        )
        .unwrap();
        let report = braid_plugins::validate_plugin_directory(&plugin_dir);
        let hash = report.content_hash.unwrap();
        let catalog_path = dir.join("braid-catalog.json");
        let catalog = json!({
            "schema": "braid-catalog",
            "catalogVersion": 1,
            "name": "Test Catalog",
            "owner": "acme",
            "plugins": [{
                "id": "acme.demo",
                "name": "Demo",
                "description": "Demo plugin",
                "categories": ["test"],
                "official": false,
                "source": { "kind": "git", "url": dir.to_string_lossy(), "ref": "main", "path": "plugins/demo" },
                "releases": [{
                    "version": "0.1.0",
                    "contentHash": hash,
                    "commit": "a".repeat(40),
                    "execution": "declarative",
                    "minimumBraid": "0.1.0",
                    "capabilities": ["settings:own"]
                }]
            }]
        });
        fs::write(
            &catalog_path,
            serde_json::to_string_pretty(&catalog).unwrap(),
        )
        .unwrap();
        let (output, code) = validate_output(&catalog_path);
        assert_eq!(code, 0, "{output}");
        assert!(output.contains("ok: catalog_schema: "));
        assert!(output.contains("ok: catalog_releases: "));
        assert!(output.contains("valid: true"));

        let mut broken = catalog.clone();
        broken["catalogVersion"] = json!(2);
        broken["plugins"][0]["source"]["kind"] = json!("local-path");
        let broken_path = dir.join("broken-catalog.json");
        fs::write(&broken_path, serde_json::to_string_pretty(&broken).unwrap()).unwrap();
        let (output, code) = validate_output(&broken_path);
        assert_eq!(code, 1, "{output}");
        assert!(output.contains("fail: catalog_version: "));
        assert!(output.contains("fail: catalog_sources: "));
    }

    #[test]
    fn inspect_prints_manifest_json_for_valid_plugin() {
        let temp = tempfile::tempdir().unwrap();
        let plugin = temp_plugin_dir(&temp, "inspect-me");
        let document = build_inspect_document(&plugin)
            .unwrap()
            .expect("valid inspect document");
        assert_eq!(document["qualified_key"], json!("local.inspect-me"));
        assert_eq!(document["version"], json!("0.1.0"));
        assert_eq!(document["execution"], json!("declarative"));
        assert!(
            document["content_hash"]
                .as_str()
                .is_some_and(|hash| hash.len() == 64)
        );
        assert_eq!(document["manifest"]["id"], json!("inspect-me"));
        assert_eq!(inspect_output(&plugin).unwrap(), 0);
        let invalid = temp.path().join("invalid");
        fs::create_dir_all(&invalid).unwrap();
        assert!(build_inspect_document(&invalid).unwrap().is_err());
        assert_eq!(inspect_output(&invalid).unwrap(), 1);
    }

    #[test]
    fn release_entry_reads_committed_head_tree() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q"]);
        git(&repo, &["checkout", "-q", "-b", "main"]);
        let plugin = repo.join("plugins/demo");
        create_plugin(
            &plugin,
            "sidecar",
            Some("demo".into()),
            Some("Demo".into()),
            Some("acme".into()),
            false,
        )
        .unwrap();
        let report = braid_plugins::validate_plugin_directory(&plugin);
        let expected_hash = report.content_hash.unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-q", "-m", "add demo plugin"]);
        let commit = git(&repo, &["rev-parse", "HEAD"]);

        // Uncommitted changes under the plugin path are excluded from the release entry.
        fs::write(plugin.join("README.md"), "# Changed but not committed\n").unwrap();
        let document = build_release_entry(&plugin)
            .unwrap()
            .expect("valid release entry");
        assert_eq!(document.path, "plugins/demo");
        assert_eq!(document.release["version"], json!("0.1.0"));
        assert_eq!(document.release["commit"], json!(commit));
        assert_eq!(document.release["contentHash"], json!(expected_hash));
        assert_eq!(document.release["execution"], json!("sidecar"));
        assert_eq!(
            document.release["minimumBraid"],
            json!(braid_plugins::host_version())
        );
        assert_eq!(document.release["capabilities"], json!(["settings:own"]));
        assert_eq!(release_entry_output(&plugin, true).unwrap(), 0);
        assert_eq!(release_entry_output(&plugin, false).unwrap(), 0);

        // The worktree helper cleans up after itself.
        let worktrees = git(&repo, &["worktree", "list", "--porcelain"]);
        assert_eq!(
            worktrees
                .lines()
                .filter(|line| line.starts_with("worktree "))
                .count(),
            1
        );
    }

    #[test]
    fn release_entry_supports_repo_root_plugins_and_rejects_invalid_head_tree() {
        let temp = tempfile::tempdir().unwrap();
        let root_repo = temp.path().join("root-repo");
        fs::create_dir_all(&root_repo).unwrap();
        git(&root_repo, &["init", "-q"]);
        git(&root_repo, &["checkout", "-q", "-b", "main"]);
        create_plugin(
            &root_repo,
            "data",
            Some("root-plugin".into()),
            Some("Root Plugin".into()),
            Some("acme".into()),
            false,
        )
        .unwrap();
        git(&root_repo, &["add", "."]);
        git(&root_repo, &["commit", "-q", "-m", "add root plugin"]);
        let document = build_release_entry(&root_repo)
            .unwrap()
            .expect("root plugin release entry");
        assert_eq!(document.path, "");
        assert_eq!(document.release["version"], json!("0.1.0"));
        assert_eq!(document.release["execution"], json!("data"));

        let broken_repo = temp.path().join("broken-repo");
        fs::create_dir_all(broken_repo.join("plugins/empty")).unwrap();
        git(&broken_repo, &["init", "-q"]);
        git(&broken_repo, &["checkout", "-q", "-b", "main"]);
        fs::write(broken_repo.join("plugins/empty/.keep"), "").unwrap();
        git(&broken_repo, &["add", "."]);
        git(&broken_repo, &["commit", "-q", "-m", "invalid plugin tree"]);
        let outcome = build_release_entry(&broken_repo.join("plugins/empty")).unwrap();
        assert!(
            outcome.is_err(),
            "invalid HEAD tree must not generate an entry"
        );
    }
}
