//! Bounded, read-only project forge reads through the GitHub CLI.
//!
//! The adapter asks the operator's logged-in `gh` for open pull requests and issues instead of
//! keeping a copy of the forge state, so a manual refresh always reflects the live repository.
//! Missing clients, authentication failures, non-GitHub origins, malformed documents and slow
//! responses are reported as errors; the server turns them into an explicit unavailable project
//! rather than a failed page.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use braid_core::ports::{ForgeReadPort, ForgeReadRequest, PortError};
use braid_protocol::error::ErrorCode;
use braid_protocol::http::{IssueSummary, PullRequestState, PullRequestSummary};
use serde_json::Value;

use crate::args;
use crate::git_text;

/// Largest number of rows one forge read returns.
const MAX_FORGE_ROWS: usize = 50;
/// Longest one `gh` invocation may run before it is treated as unavailable.
const GH_TIMEOUT: Duration = Duration::from_secs(10);

/// GitHub CLI implementation of the bounded project forge read port.
pub struct GitForgeReadService {
    gh_executable: PathBuf,
}

impl GitForgeReadService {
    /// Build a service that runs the `gh` executable found on `PATH`.
    pub fn new() -> Self {
        Self {
            gh_executable: PathBuf::from("gh"),
        }
    }

    /// Build a service that runs a specific `gh` executable.
    ///
    /// A host injects an explicit path when its client lives outside `PATH`, and a test injects a
    /// script to keep the forge interaction deterministic.
    pub fn with_gh_executable(gh_executable: PathBuf) -> Self {
        Self { gh_executable }
    }
}

impl Default for GitForgeReadService {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl ForgeReadPort for GitForgeReadService {
    async fn pull_requests(
        &self,
        request: ForgeReadRequest,
    ) -> Result<Vec<PullRequestSummary>, PortError> {
        let gh = self.gh_executable.clone();
        read(gh, request.repository_root, ForgeKind::PullRequests).await
    }

    async fn issues(&self, request: ForgeReadRequest) -> Result<Vec<IssueSummary>, PortError> {
        let gh = self.gh_executable.clone();
        let rows = read_json(gh, request.repository_root, ForgeKind::Issues).await?;
        parse_issues(&rows)
    }
}

/// Which bounded listing one `gh` invocation requests.
#[derive(Clone, Copy)]
enum ForgeKind {
    PullRequests,
    Issues,
}

impl ForgeKind {
    fn context(self) -> &'static str {
        match self {
            Self::PullRequests => "pull request read",
            Self::Issues => "issue read",
        }
    }

    fn arguments(self) -> [&'static str; 4] {
        match self {
            Self::PullRequests => ["pr", "list", "--state", "open"],
            Self::Issues => ["issue", "list", "--state", "open"],
        }
    }

    fn fields(self) -> &'static str {
        match self {
            Self::PullRequests => "number,title,state,headRefName,baseRefName,url",
            Self::Issues => "number,title,labels,url",
        }
    }
}

/// Run one blocking forge read off the async worker.
async fn read(
    gh: PathBuf,
    root: PathBuf,
    kind: ForgeKind,
) -> Result<Vec<PullRequestSummary>, PortError> {
    let rows = read_json(gh, root, kind).await?;
    parse_pull_requests(&rows)
}

async fn read_json(gh: PathBuf, root: PathBuf, kind: ForgeKind) -> Result<Vec<Value>, PortError> {
    tokio::task::spawn_blocking(move || run_blocking(&gh, &root, kind))
        .await
        .map_err(|error| {
            PortError::new(
                ErrorCode::GitUnavailable,
                format!("{} task failed: {error}", kind.context()),
            )
        })?
}

/// Verify the origin, run `gh` under a bounded timeout and decode its document.
fn run_blocking(gh: &Path, root: &Path, kind: ForgeKind) -> Result<Vec<Value>, PortError> {
    ensure_github_origin(root, kind)?;
    let mut command = Command::new(gh);
    let arguments = kind.arguments();
    command.args(arguments);
    let mut child = command
        .arg("--json")
        .arg(kind.fields())
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| {
            PortError::new(
                ErrorCode::GitUnavailable,
                format!("{} could not start gh: {error}", kind.context()),
            )
        })?;
    let deadline = Instant::now() + GH_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(PortError::new(
                    ErrorCode::GitUnavailable,
                    format!(
                        "{} timed out after {} seconds",
                        kind.context(),
                        GH_TIMEOUT.as_secs()
                    ),
                ));
            }
            Err(error) => {
                let _ = child.kill();
                return Err(PortError::new(
                    ErrorCode::GitUnavailable,
                    format!("{} failed while waiting for gh: {error}", kind.context()),
                ));
            }
        }
    }
    let output = child.wait_with_output().map_err(|error| {
        PortError::new(
            ErrorCode::GitUnavailable,
            format!("{} could not read gh output: {error}", kind.context()),
        )
    })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = stderr.trim();
        let detail = if detail.is_empty() {
            output.status.to_string()
        } else {
            detail.to_owned()
        };
        return Err(PortError::new(
            ErrorCode::GitUnavailable,
            format!("{} failed: {detail}", kind.context()),
        ));
    }
    let values = serde_json::from_slice::<Vec<Value>>(&output.stdout).map_err(|error| {
        PortError::new(
            ErrorCode::GitUnavailable,
            format!("{} returned malformed JSON: {error}", kind.context()),
        )
    })?;
    Ok(values.into_iter().take(MAX_FORGE_ROWS).collect())
}

/// Refuse a repository whose `origin` remote is not a GitHub URL.
fn ensure_github_origin(root: &Path, kind: ForgeKind) -> Result<(), PortError> {
    let origin = git_text(root, &args(&["remote", "get-url", "origin"])).map_err(|error| {
        PortError::new(
            ErrorCode::GitUnavailable,
            format!(
                "{} could not read the origin remote: {error}",
                kind.context()
            ),
        )
    })?;
    if origin.to_ascii_lowercase().contains("github.com") {
        Ok(())
    } else {
        Err(PortError::new(
            ErrorCode::GitUnavailable,
            format!("{} needs a GitHub origin remote", kind.context()),
        ))
    }
}

fn parse_pull_requests(values: &[Value]) -> Result<Vec<PullRequestSummary>, PortError> {
    values
        .iter()
        .map(|value| {
            Ok(PullRequestSummary {
                number: required_i64(value, "number", "pull request")?,
                title: required_str(value, "title", "pull request")?,
                state: wire_state(
                    value
                        .get("state")
                        .and_then(Value::as_str)
                        .unwrap_or_default(),
                ),
                head_branch: required_str(value, "headRefName", "pull request")?,
                base_branch: required_str(value, "baseRefName", "pull request")?,
                url: required_str(value, "url", "pull request")?,
            })
        })
        .collect()
}

fn parse_issues(values: &[Value]) -> Result<Vec<IssueSummary>, PortError> {
    values
        .iter()
        .map(|value| {
            let labels = match value.get("labels") {
                Some(Value::Array(items)) => items
                    .iter()
                    .map(|label| {
                        label.as_str().map(str::to_owned).ok_or_else(|| {
                            PortError::new(
                                ErrorCode::GitUnavailable,
                                "issue read returned a non-string label",
                            )
                        })
                    })
                    .collect::<Result<Vec<_>, _>>()?,
                Some(_) => {
                    return Err(PortError::new(
                        ErrorCode::GitUnavailable,
                        "issue read returned malformed labels",
                    ));
                }
                None => Vec::new(),
            };
            Ok(IssueSummary {
                number: required_i64(value, "number", "issue")?,
                title: required_str(value, "title", "issue")?,
                labels,
                url: required_str(value, "url", "issue")?,
            })
        })
        .collect()
}

fn required_i64(value: &Value, field: &str, context: &str) -> Result<i64, PortError> {
    value.get(field).and_then(Value::as_i64).ok_or_else(|| {
        PortError::new(
            ErrorCode::GitUnavailable,
            format!("{context} read returned a malformed {field} field"),
        )
    })
}

fn required_str(value: &Value, field: &str, context: &str) -> Result<String, PortError> {
    value
        .get(field)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| {
            PortError::new(
                ErrorCode::GitUnavailable,
                format!("{context} read returned a malformed {field} field"),
            )
        })
}

/// Map the forge's state names onto the wire states, keeping unknown values distinguishable.
fn wire_state(state: &str) -> PullRequestState {
    match state.to_ascii_uppercase().as_str() {
        "OPEN" => PullRequestState::Open,
        "DRAFT" => PullRequestState::Draft,
        "MERGED" => PullRequestState::Merged,
        "CLOSED" => PullRequestState::Closed,
        _ => PullRequestState::Unknown,
    }
}
