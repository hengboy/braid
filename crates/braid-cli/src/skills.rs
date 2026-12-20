//! Install and inspect the small agent-facing Braid skill file.

use std::path::PathBuf;

use serde_json::{Value, json};

use crate::client::CliError;

pub use braid_protocol::BRAID_SKILL_MD as SKILL_MD;

#[derive(Debug, clap::Subcommand)]
pub enum SkillsAction {
    /// Install the Braid skill into agent skill directories.
    Install {
        /// Comma-separated targets: all, claude, codex, opencode.
        #[arg(long, default_value = "all")]
        target: String,
        #[arg(long)]
        json: bool,
    },
    /// Report which agent skill directories contain the Braid skill.
    Status {
        #[arg(long)]
        json: bool,
    },
}

pub fn wants_json(action: &SkillsAction) -> bool {
    match action {
        SkillsAction::Install { json, .. } | SkillsAction::Status { json } => *json,
    }
}

fn home_dir() -> Result<PathBuf, CliError> {
    dirs::home_dir()
        .ok_or_else(|| CliError::new("unavailable", "home directory could not be resolved"))
}

fn targets() -> Result<Vec<(&'static str, PathBuf)>, CliError> {
    let home = home_dir()?;
    Ok(vec![
        ("claude", home.join(".claude/skills/braid/SKILL.md")),
        ("codex", home.join(".agents/skills/braid/SKILL.md")),
        (
            "opencode",
            home.join(".config/opencode/skills/braid/SKILL.md"),
        ),
    ])
}

fn selected_targets(target: &str) -> Result<Vec<String>, CliError> {
    let requested: Vec<String> = target
        .split(',')
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .collect();
    if requested.is_empty() || requested.iter().any(|value| value == "all") {
        return Ok(vec![
            "claude".to_owned(),
            "codex".to_owned(),
            "opencode".to_owned(),
        ]);
    }
    for name in &requested {
        if !matches!(name.as_str(), "claude" | "codex" | "opencode") {
            return Err(CliError::new(
                "validation_failed",
                format!("unknown skill target `{name}`; use claude, codex, opencode or all"),
            ));
        }
    }
    Ok(requested)
}

pub fn run(action: SkillsAction) -> Result<Value, CliError> {
    match action {
        SkillsAction::Install { target, .. } => {
            let selected = selected_targets(&target)?;
            let mut installed = Vec::new();
            for (name, path) in targets()? {
                if !selected.iter().any(|value| value == name) {
                    continue;
                }
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent).map_err(|error| {
                        CliError::new(
                            "io_error",
                            format!("create skill directory {}: {error}", parent.display()),
                        )
                    })?;
                }
                std::fs::write(&path, SKILL_MD).map_err(|error| {
                    CliError::new(
                        "io_error",
                        format!("write skill file {}: {error}", path.display()),
                    )
                })?;
                installed.push(json!({ "target": name, "path": path }));
            }
            Ok(json!({ "installed": installed }))
        }
        SkillsAction::Status { .. } => {
            let mut rows = Vec::new();
            for (name, path) in targets()? {
                let exists = path.is_file();
                let up_to_date = exists
                    && std::fs::read_to_string(&path)
                        .map(|text| text == SKILL_MD)
                        .unwrap_or(false);
                rows.push(json!({
                    "target": name,
                    "path": path,
                    "installed": exists,
                    "up_to_date": up_to_date,
                }));
            }
            Ok(json!({ "targets": rows }))
        }
    }
}
