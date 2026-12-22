//! Bounded, read-only project forge reads through the GitHub CLI.
//!
//! The adapter asks the operator's logged-in `gh` for open pull requests and issues instead of
//! keeping a copy of the forge state, so a manual refresh always reflects the live repository.
//! Missing clients, authentication failures, non-GitHub origins, malformed documents and slow
//! responses are reported as errors; the server turns them into an explicit unavailable project
//! rather than a failed page. Detail context reads and the explicit merge write stay bounded by
//! the same timeout and origin checks.

use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::time::Duration;

use async_trait::async_trait;
use braid_core::ports::{
    ForgeIssueComment, ForgeIssueContext, ForgeIssueContextRequest, ForgeMergeRequest,
    ForgePullRequestCheck, ForgePullRequestContext, ForgePullRequestContextRequest,
    ForgePullRequestFile, ForgeReadPort, ForgeReadRequest, PortError,
};
use braid_core::proxy::ProxyEnv;
use braid_core::text::sanitize_and_bound;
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
/// Byte ceiling for one short context string such as a title, branch or path.
const MAX_FORGE_TEXT_BYTES: usize = 512;
/// Byte ceiling for an issue or pull request body.
const MAX_FORGE_BODY_BYTES: usize = 16 * 1024;
/// Byte ceiling for one unified pull request diff.
const MAX_FORGE_DIFF_BYTES: usize = 64 * 1024;
/// Largest changed-file list kept in one pull request context.
const MAX_FORGE_FILES: usize = 200;
/// Largest CI check list kept in one pull request context.
const MAX_FORGE_CHECKS: usize = 50;
/// Largest comment list kept in one issue context.
const MAX_FORGE_COMMENTS: usize = 50;
/// Byte ceiling for one issue comment body.
const MAX_FORGE_COMMENT_BYTES: usize = 4 * 1024;
/// Byte ceiling for one sanitized forge error detail.
const MAX_FORGE_ERROR_BYTES: usize = 2 * 1024;

/// GitHub CLI implementation of the bounded project forge read port.
pub struct GitForgeReadService {
    gh_executable: PathBuf,
    timeout: Duration,
    proxy_env: ProxyEnv,
}

impl GitForgeReadService {
    /// Build a service that runs the `gh` executable found on `PATH`.
    pub fn new() -> Self {
        Self {
            gh_executable: PathBuf::from("gh"),
            timeout: GH_TIMEOUT,
            proxy_env: ProxyEnv::default(),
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
            proxy_env: ProxyEnv::default(),
        }
    }

    /// Build with an explicit per-invocation timeout instead of [`GH_TIMEOUT`].
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Overlay the host proxy environment on every `gh` invocation.
    pub fn with_proxy_env(mut self, proxy_env: ProxyEnv) -> Self {
        self.proxy_env = proxy_env;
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
            &self.proxy_env,
            request.repository_root,
            ForgeKind::PullRequests,
        )
        .await?;
        parse_pull_requests(&rows)
    }

    async fn issues(&self, request: ForgeReadRequest) -> Result<Vec<IssueSummary>, PortError> {
        let gh = self.gh_executable.clone();
        let rows = read_json(
            gh,
            self.timeout,
            &self.proxy_env,
            request.repository_root,
            ForgeKind::Issues,
        )
        .await?;
        parse_issues(&rows)
    }

    async fn pull_request_context(
        &self,
        request: ForgePullRequestContextRequest,
    ) -> Result<ForgePullRequestContext, PortError> {
        let context = "pull request review context read";
        ensure_github_context(request.repository_root.clone(), context).await?;
        let number = request.number.to_string();
        let view_arguments = vec![
            "pr".to_owned(),
            "view".to_owned(),
            number.clone(),
            "--json".to_owned(),
            "number,title,body,url,state,author,headRefName,baseRefName,updatedAt,additions,\
             deletions,changedFiles,files,statusCheckRollup"
                .to_owned(),
        ];
        let view = run_gh_json(
            &self.gh_executable,
            self.timeout,
            &self.proxy_env,
            &request.repository_root,
            context,
            &view_arguments,
        )
        .await?;
        let diff_arguments = vec!["pr".to_owned(), "diff".to_owned(), number];
        let diff_output = capture_gh(
            &self.gh_executable,
            self.timeout,
            &self.proxy_env,
            &request.repository_root,
            "pull request diff read",
            &diff_arguments,
        )
        .await?;
        require_success(&diff_output, "pull request diff read")?;
        let diff = sanitize_and_bound(
            &String::from_utf8_lossy(&diff_output.stdout),
            MAX_FORGE_DIFF_BYTES,
        );
        parse_pull_request_context(&view, diff)
    }

    async fn issue_context(
        &self,
        request: ForgeIssueContextRequest,
    ) -> Result<ForgeIssueContext, PortError> {
        let context = "issue research context read";
        ensure_github_context(request.repository_root.clone(), context).await?;
        let arguments = vec![
            "issue".to_owned(),
            "view".to_owned(),
            request.number.to_string(),
            "--json".to_owned(),
            "number,title,body,url,state,author,labels,comments".to_owned(),
        ];
        let view = run_gh_json(
            &self.gh_executable,
            self.timeout,
            &self.proxy_env,
            &request.repository_root,
            context,
            &arguments,
        )
        .await?;
        parse_issue_context(&view)
    }

    async fn merge_pull_request(&self, request: ForgeMergeRequest) -> Result<(), PortError> {
        let context = "pull request merge";
        ensure_github_context(request.repository_root.clone(), context).await?;
        let arguments = vec![
            "pr".to_owned(),
            "merge".to_owned(),
            request.number.to_string(),
            "--squash".to_owned(),
        ];
        let output = capture_gh(
            &self.gh_executable,
            self.timeout,
            &self.proxy_env,
            &request.repository_root,
            context,
            &arguments,
        )
        .await?;
        if output.status.success() {
            return Ok(());
        }
        Err(classify_merge_failure(&output))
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
    proxy_env: &ProxyEnv,
    root: PathBuf,
    kind: ForgeKind,
) -> Result<Vec<Value>, PortError> {
    ensure_github_context(root.clone(), kind.context()).await?;
    let mut arguments = kind
        .arguments()
        .into_iter()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    arguments.push("--limit".to_owned());
    arguments.push(MAX_FORGE_ROWS.to_string());
    arguments.push("--json".to_owned());
    arguments.push(kind.fields().to_owned());
    let output = capture_gh(&gh, timeout, proxy_env, &root, kind.context(), &arguments).await?;
    require_success(&output, kind.context())?;
    let values = serde_json::from_slice::<Vec<Value>>(&output.stdout).map_err(|error| {
        PortError::new(
            ErrorCode::GitUnavailable,
            format!("{} returned malformed JSON: {error}", kind.context()),
        )
    })?;
    Ok(values.into_iter().take(MAX_FORGE_ROWS).collect())
}

/// Run `gh` under a bounded timeout and return its complete output.
///
/// `wait_with_output` drains stdout and stderr concurrently while the child runs, so a document
/// above the OS pipe buffer never blocks the child; the budget is enforced around that wait and
/// the child is killed if it outlives the budget.
async fn capture_gh(
    gh: &Path,
    timeout: Duration,
    proxy_env: &ProxyEnv,
    root: &Path,
    context: &'static str,
    arguments: &[String],
) -> Result<Output, PortError> {
    let mut command = Command::new(gh);
    command
        .args(arguments)
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    proxy_env.apply_tokio(&mut command);
    let child = command.spawn().map_err(|error| {
        PortError::new(
            ErrorCode::GitUnavailable,
            format!("{context} could not start gh: {error}"),
        )
    })?;
    match tokio::time::timeout(timeout, child.wait_with_output()).await {
        Ok(Ok(output)) => Ok(output),
        Ok(Err(error)) => Err(PortError::new(
            ErrorCode::GitUnavailable,
            format!("{context} could not read gh output: {error}"),
        )),
        Err(_) => Err(PortError::new(
            ErrorCode::GitUnavailable,
            format!(
                "{context} timed out after {} seconds",
                timeout.as_secs_f64()
            ),
        )),
    }
}

fn failure_detail(output: &Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let detail = stderr.trim();
    if detail.is_empty() {
        output.status.to_string()
    } else {
        sanitize_and_bound(detail, MAX_FORGE_ERROR_BYTES)
    }
}

fn require_success(output: &Output, context: &str) -> Result<(), PortError> {
    if output.status.success() {
        Ok(())
    } else {
        Err(PortError::new(
            ErrorCode::GitUnavailable,
            format!("{context} failed: {}", failure_detail(output)),
        ))
    }
}

fn classify_merge_failure(output: &Output) -> PortError {
    let detail = failure_detail(output);
    let lower = detail.to_ascii_lowercase();
    let code = if lower.contains("not found")
        || lower.contains("could not resolve")
        || lower.contains("no pull request")
    {
        ErrorCode::NotFound
    } else if lower.contains("conflict")
        || lower.contains("not mergeable")
        || lower.contains("already merged")
        || lower.contains("cannot be merged")
        || lower.contains("required")
    {
        ErrorCode::InvalidState
    } else {
        ErrorCode::GitUnavailable
    };
    PortError::new(code, format!("pull request merge failed: {detail}"))
}

async fn run_gh_json(
    gh: &Path,
    timeout: Duration,
    proxy_env: &ProxyEnv,
    root: &Path,
    context: &'static str,
    arguments: &[String],
) -> Result<Value, PortError> {
    let output = capture_gh(gh, timeout, proxy_env, root, context, arguments).await?;
    require_success(&output, context)?;
    serde_json::from_slice::<Value>(&output.stdout).map_err(|error| {
        PortError::new(
            ErrorCode::GitUnavailable,
            format!("{context} returned malformed JSON: {error}"),
        )
    })
}

async fn ensure_github_context(root: PathBuf, context: &'static str) -> Result<(), PortError> {
    tokio::task::spawn_blocking(move || ensure_github_origin(&root, context))
        .await
        .map_err(|error| {
            PortError::new(
                ErrorCode::GitUnavailable,
                format!("{context} task failed: {error}"),
            )
        })?
}

/// Refuse a repository whose `origin` remote is not a GitHub URL.
fn ensure_github_origin(root: &Path, context: &str) -> Result<(), PortError> {
    match origin_remote_url(root) {
        Some(origin) if origin.to_ascii_lowercase().contains("github.com") => Ok(()),
        Some(_) => Err(PortError::new(
            ErrorCode::GitUnavailable,
            format!("{context} needs a GitHub origin remote"),
        )),
        None => Err(PortError::new(
            ErrorCode::GitUnavailable,
            format!("{context} could not read the origin remote"),
        )),
    }
}

/// Keep printable text only and cut at a UTF-8 boundary with an explicit ellipsis.
fn bound_str(value: Option<&Value>, max_bytes: usize) -> String {
    value
        .and_then(Value::as_str)
        .map(|text| sanitize_and_bound(text, max_bytes))
        .unwrap_or_default()
}

fn author_login(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(login)) => sanitize_and_bound(login, MAX_FORGE_TEXT_BYTES),
        Some(Value::Object(map)) => map
            .get("login")
            .and_then(Value::as_str)
            .map(|login| sanitize_and_bound(login, MAX_FORGE_TEXT_BYTES))
            .unwrap_or_default(),
        _ => String::new(),
    }
}

fn parse_pull_request_context(
    value: &Value,
    diff: String,
) -> Result<ForgePullRequestContext, PortError> {
    let files = parse_pull_request_files(value.get("files"));
    let checks = parse_pull_request_checks(value.get("statusCheckRollup"));
    let additions = value
        .get("additions")
        .and_then(Value::as_i64)
        .unwrap_or_else(|| files.iter().map(|file| file.additions).sum());
    let deletions = value
        .get("deletions")
        .and_then(Value::as_i64)
        .unwrap_or_else(|| files.iter().map(|file| file.deletions).sum());
    let changed_files = value
        .get("changedFiles")
        .and_then(Value::as_i64)
        .unwrap_or(files.len() as i64);
    Ok(ForgePullRequestContext {
        number: value.get("number").and_then(Value::as_i64).unwrap_or(0),
        title: bound_str(value.get("title"), MAX_FORGE_TEXT_BYTES),
        body: bound_str(value.get("body"), MAX_FORGE_BODY_BYTES),
        url: bound_str(value.get("url"), MAX_FORGE_TEXT_BYTES),
        state: wire_state(
            value
                .get("state")
                .and_then(Value::as_str)
                .unwrap_or_default(),
        ),
        author: author_login(value.get("author")),
        head_branch: bound_str(value.get("headRefName"), MAX_FORGE_TEXT_BYTES),
        base_branch: bound_str(value.get("baseRefName"), MAX_FORGE_TEXT_BYTES),
        updated_at: bound_str(value.get("updatedAt"), MAX_FORGE_TEXT_BYTES),
        additions,
        deletions,
        changed_files,
        files,
        diff,
        checks,
    })
}

fn parse_pull_request_files(value: Option<&Value>) -> Vec<ForgePullRequestFile> {
    let Some(Value::Array(items)) = value else {
        return Vec::new();
    };
    items
        .iter()
        .take(MAX_FORGE_FILES)
        .filter_map(|item| {
            let path = item.get("path").and_then(Value::as_str)?;
            Some(ForgePullRequestFile {
                path: sanitize_and_bound(path, MAX_FORGE_TEXT_BYTES),
                additions: item.get("additions").and_then(Value::as_i64).unwrap_or(0),
                deletions: item.get("deletions").and_then(Value::as_i64).unwrap_or(0),
            })
        })
        .collect()
}

fn parse_pull_request_checks(value: Option<&Value>) -> Vec<ForgePullRequestCheck> {
    let Some(Value::Array(items)) = value else {
        return Vec::new();
    };
    items
        .iter()
        .take(MAX_FORGE_CHECKS)
        .filter_map(|item| {
            let name = item
                .get("name")
                .and_then(Value::as_str)
                .or_else(|| item.get("context").and_then(Value::as_str))?;
            let status = item
                .get("conclusion")
                .and_then(Value::as_str)
                .filter(|status| !status.is_empty())
                .or_else(|| item.get("status").and_then(Value::as_str))
                .or_else(|| item.get("state").and_then(Value::as_str))
                .unwrap_or("unknown");
            Some(ForgePullRequestCheck {
                name: sanitize_and_bound(name, MAX_FORGE_TEXT_BYTES),
                status: status.to_ascii_lowercase(),
            })
        })
        .collect()
}

fn parse_issue_context(value: &Value) -> Result<ForgeIssueContext, PortError> {
    let labels = parse_labels(value.get("labels"), "issue read")?;
    let comments = value
        .get("comments")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .take(MAX_FORGE_COMMENTS)
                .map(|item| ForgeIssueComment {
                    author: author_login(item.get("author")),
                    body: bound_str(item.get("body"), MAX_FORGE_COMMENT_BYTES),
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(ForgeIssueContext {
        number: value.get("number").and_then(Value::as_i64).unwrap_or(0),
        title: bound_str(value.get("title"), MAX_FORGE_TEXT_BYTES),
        body: bound_str(value.get("body"), MAX_FORGE_BODY_BYTES),
        url: bound_str(value.get("url"), MAX_FORGE_TEXT_BYTES),
        state: value
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_ascii_lowercase(),
        author: author_login(value.get("author")),
        labels,
        comments,
    })
}

fn parse_labels(value: Option<&Value>, context: &str) -> Result<Vec<String>, PortError> {
    match value {
        Some(Value::Array(items)) => items
            .iter()
            .map(|label| match label {
                // `gh --json labels` serializes label objects; older documents and fakes
                // carry plain strings.
                Value::String(name) => Ok(name.clone()),
                Value::Object(_) => label
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .ok_or_else(|| {
                        PortError::new(
                            ErrorCode::GitUnavailable,
                            format!("{context} returned a label without a name"),
                        )
                    }),
                _ => Err(PortError::new(
                    ErrorCode::GitUnavailable,
                    format!("{context} returned a malformed label"),
                )),
            })
            .collect(),
        Some(_) => Err(PortError::new(
            ErrorCode::GitUnavailable,
            format!("{context} returned malformed labels"),
        )),
        None => Ok(Vec::new()),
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
            let labels = parse_labels(value.get("labels"), "issue read")?;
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
