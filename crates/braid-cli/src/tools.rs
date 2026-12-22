//! Tool administration for the headless host.
//!
//! `braid tools` installs registry tools from a manifest or a digest-verified local archive,
//! lists what is installed under `<data_dir>/tools` and removes a tool by id. Installation,
//! digest verification, extraction confinement and removal semantics belong to
//! [`braid_adapters::tools`]; this module only parses the command line, enforces that exactly one
//! install source was supplied and prints one JSON object per installed tool.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use braid_adapters::tools::{self, InstalledTool};
use clap::Subcommand;

/// Tool administration actions.
#[derive(Debug, Subcommand)]
pub enum ToolsAction {
    /// Print one JSON object per installed tool.
    List,
    /// Install a tool from a manifest or a digest-verified local archive.
    Install {
        /// Identifier of the tool to install.
        id: String,
        /// Manifest URL or path declaring installable tools.
        #[arg(long)]
        manifest: Option<String>,
        /// Local archive containing the tool.
        #[arg(long)]
        file: Option<PathBuf>,
        /// SHA-256 of the local archive as sixty-four lowercase hexadecimal characters.
        #[arg(long)]
        sha256: Option<String>,
    },
    /// Remove an installed tool.
    Remove {
        /// Identifier printed by `braid tools list`.
        id: String,
    },
}

/// Run one tool administration action against the shared data directory.
pub async fn run_tools(action: ToolsAction, data_dir: &Path) -> Result<()> {
    let tools_dir = data_dir.join("tools");
    match action {
        ToolsAction::List => {
            for tool in tools::list(&tools_dir).context("list installed tools")? {
                print_tool(&tool);
            }
        }
        ToolsAction::Install {
            id,
            manifest,
            file,
            sha256,
        } => {
            // The source is resolved before any install runs, so a malformed invocation can never
            // leave a tool directory behind.
            let installed = match (manifest, file, sha256) {
                (Some(manifest), None, None) => {
                    let proxy = braid_core::proxy::ProxyRuntime::start(data_dir)
                        .await
                        .context("start the network proxy relay")?;
                    tools::install_from_manifest_with_proxy(&manifest, &id, &tools_dir, &proxy)
                        .await
                }
                (None, Some(file), Some(sha256)) => {
                    tools::install_from_file(&file, &sha256, &id, &tools_dir).await
                }
                (None, Some(_), None) => bail!("installing `--file` requires `--sha256 <hex>`"),
                (None, None, Some(_)) => bail!("`--sha256` requires `--file <path>`"),
                (None, None, None) => bail!(
                    "installing a tool requires `--manifest <url|path>` or `--file <path> \
                     --sha256 <hex>`"
                ),
                (Some(_), Some(_), _) => {
                    bail!("`--manifest` and `--file` are mutually exclusive install sources")
                }
                (Some(_), None, Some(_)) => {
                    bail!("`--sha256` is only valid together with `--file`")
                }
            }
            .with_context(|| format!("install tool {id}"))?;
            print_tool(&installed);
        }
        ToolsAction::Remove { id } => {
            tools::remove(&tools_dir, &id).with_context(|| format!("remove tool {id}"))?;
            println!("removed {id}");
        }
    }
    Ok(())
}

/// Print one installed tool as a single JSON object line.
fn print_tool(tool: &InstalledTool) {
    println!(
        "{}",
        serde_json::json!({
            "id": tool.id,
            "version": tool.version,
            "path": tool.path,
        })
    );
}
