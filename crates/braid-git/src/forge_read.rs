//! Bounded, read-only project forge reads through the GitHub CLI.
//!
//! The adapter asks the operator's logged-in `gh` for open pull requests and issues instead of
//! keeping a copy of the forge state, so a manual refresh always reflects the live repository.
//! Missing clients, authentication failures, non-GitHub origins, malformed documents and slow
//! responses are reported as errors; the server turns them into an explicit unavailable project
//! rather than a failed page.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use async_trait::async_trait;
use braid_core::ports::{ForgeReadPort, ForgeReadRequest, PortError};
use braid_protocol::error::ErrorCode;
use braid_protocol::http::{IssueSummary, PullRequestState, PullRequestSummary};
use serde_json::Value;
use tokio::process::Command;

use crate::origin_remote_url;
use crate::wire_state;

/// Largest number of rows one forge read returns.
const MAX_FORGE_ROWS: usize = 50;
/// Longest one `gh` invocation may run before it is treated as unavailable.
const GH_TIMEOUT: Duration = Duration::from_secs(10);

/// GitHub CLI implementation of the bounded project forge read port.
pub struct GitForgeReadService {
    gh_executable: PathBuf,
    timeout: Duration,
}

impl GitForgeReadService {
    /// Build a service that runs the `gh` executable found on `PATH`.
    pub fn new() -> Self {
        Self {
            gh_executable: PathBuf::from("gh"),
            timeout: GH_TIMEOUT,
        }
    }

    /// Build a service that runs a specific `gh` executable.
    ///
    /// A host injects an explicit path when its client lives outside `PATH`, and a test injects a
    /// script to keep the forge interaction deterministic.
    pub fn with_gh_executable(gh_executable: PathBuf) -> Self {
        Self {
            gh_executable,
            timeout: GH_TIMEOUT,
        }
    }

    /// Build with an explicit per-invocation timeout instead of [`GH_TIMEOUT`].
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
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
        let rows = read_json(
            gh,
            self.timeout,
            request.repository_root,
            ForgeKind::PullRequests,
        )
        .await?;
        parse_pull_requests(&rows)
    }

    async fn issues(&self, request: ForgeReadRequest) -> Result<Vec<IssueSummary>, PortError> {
        let gh = self.gh_executable.clone();
        let rows = read_json(gh, self.timeout, request.repository_root, ForgeKind::Issues).await?;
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
            Self::PullRequests => "number,title,state,isDraft,headRefName,baseRefName,url",
            Self::Issues => "number,title,labels,url",
        }
    }
}

async fn read_json(
    gh: PathBuf,
    timeout: Duration,
    root: PathBuf,
    kind: ForgeKind,
) -> Result<Vec<Value>, PortError> {
    let origin_root = root.clone();
    tokio::task::spawn_blocking(move || ensure_github_origin(&origin_root, kind))
        .await
        .map_err(|error| {
            PortError::new(
                ErrorCode::GitUnavailable,
                format!("{} task failed: {error}", kind.context()),
            )
        })??;
    run_command(&gh, timeout, &root, kind).await
}

/// Run `gh` under a bounded timeout and decode its document.
///
/// `wait_with_output` drains stdout and stderr concurrently while the child runs, so a document
/// above the OS pipe buffer never blocks the child; the budget is enforced around that wait and
/// the child is killed if it outlives the budget.
async fn run_command(
    gh: &Path,
    timeout: Duration,
    root: &Path,
    kind: ForgeKind,
) -> Result<Vec<Value>, PortError> {
    let mut command = Command::new(gh);
    command
        .args(kind.arguments())
        .arg("--limit")
        .arg(MAX_FORGE_ROWS.to_string())
        .arg("--json")
        .arg(kind.fields())
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let child = command.spawn().map_err(|error| {
        PortError::new(
            ErrorCode::GitUnavailable,
            format!("{} could not start gh: {error}", kind.context()),
        )
    })?;
    let output = match tokio::time::timeout(timeout, child.wait_with_output()).await {
        Ok(Ok(output)) => output,
        Ok(Err(error)) => {
            return Err(PortError::new(
                ErrorCode::GitUnavailable,
                format!("{} could not read gh output: {error}", kind.context()),
            ));
        }
        Err(_) => {
            return Err(PortError::new(
                ErrorCode::GitUnavailable,
                format!(
                    "{} timed out after {} seconds",
                    kind.context(),
                    timeout.as_secs_f64()
                ),
            ));
        }
    };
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
    match origin_remote_url(root) {
        Some(origin) if origin.to_ascii_lowercase().contains("github.com") => Ok(()),
        Some(_) => Err(PortError::new(
            ErrorCode::GitUnavailable,
            format!("{} needs a GitHub origin remote", kind.context()),
        )),
        None => Err(PortError::new(
            ErrorCode::GitUnavailable,
            format!("{} could not read the origin remote", kind.context()),
        )),
    }
}

fn parse_pull_requests(values: &[Value]) -> Result<Vec<PullRequestSummary>, PortError> {
    values
        .iter()
        .map(|value| {
            let state = wire_state(
                value
                    .get("state")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
            );
            // GitHub reports a draft as an OPEN pull request with `isDraft` set; the wire keeps a
            // distinct draft state so the page can distinguish it.
            let state = if state == PullRequestState::Open
                && value.get("isDraft").and_then(Value::as_bool) == Some(true)
            {
                PullRequestState::Draft
            } else {
                state
            };
            Ok(PullRequestSummary {
                number: required_i64(value, "number", "pull request")?,
                title: required_str(value, "title", "pull request")?,
                state,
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
                        // `gh --json labels` serializes label objects; older documents and fakes
                        // carry plain strings.
                        match label {
                            Value::String(name) => Ok(name.clone()),
                            Value::Object(_) => label
                                .get("name")
                                .and_then(Value::as_str)
                                .map(str::to_owned)
                                .ok_or_else(|| {
                                    PortError::new(
                                        ErrorCode::GitUnavailable,
                                        "issue read returned a label without a name",
                                    )
                                }),
                            _ => Err(PortError::new(
                                ErrorCode::GitUnavailable,
                                "issue read returned a malformed label",
                            )),
                        }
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
