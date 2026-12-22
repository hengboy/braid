//! Read-only pull request stack discovery through the GitHub CLI.
//!
//! The adapter shells out to a local `gh` executable, so it never touches the network on its own
//! and inherits the operator's existing authentication. Everything it cannot answer — a missing or
//! unauthenticated client, a malformed document or a repository whose `origin` is not GitHub — is
//! reported as an empty stack, because a forge failure must never fail the turn or merge that
//! scheduled the read.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use async_trait::async_trait;
use braid_core::ports::{PortError, PullRequestPort, PullRequestSyncRequest};
use braid_core::proxy::ProxyEnv;
use braid_protocol::http::PullRequestRecord;
use serde_json::Value;

use crate::{origin_remote_url, wire_state};

/// Fields of one `gh pr list --json` entry this adapter consumes.
struct GhPullRequest {
    number: i64,
    title: String,
    state: String,
    head_branch: String,
    base_branch: String,
    url: String,
}

/// GitHub CLI implementation of the read-only pull request port.
pub struct GitPullRequestService {
    gh_executable: PathBuf,
    proxy_env: ProxyEnv,
}

impl GitPullRequestService {
    /// Build a service that runs the `gh` executable found on `PATH`.
    pub fn new() -> Self {
        Self {
            gh_executable: PathBuf::from("gh"),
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
            proxy_env: ProxyEnv::default(),
        }
    }

    /// Overlay the host proxy environment on every `gh` invocation.
    pub fn with_proxy_env(mut self, proxy_env: ProxyEnv) -> Self {
        self.proxy_env = proxy_env;
        self
    }
}

impl Default for GitPullRequestService {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl PullRequestPort for GitPullRequestService {
    async fn sync(
        &self,
        request: PullRequestSyncRequest,
    ) -> Result<Vec<PullRequestRecord>, PortError> {
        let gh = self.gh_executable.clone();
        let proxy_env = self.proxy_env.clone();
        let root = request.repository_root;
        // `gh` is a blocking child process, so the read runs off the async worker. A panicked task
        // is as unanswerable as a missing client and degrades the same way.
        let records = tokio::task::spawn_blocking(move || sync_blocking(&gh, &root, &proxy_env))
            .await
            .unwrap_or_default();
        Ok(records)
    }
}

/// Read the current stack, returning nothing at all when the forge cannot be asked.
fn sync_blocking(gh: &Path, root: &Path, proxy_env: &ProxyEnv) -> Vec<PullRequestRecord> {
    if !origin_is_github(root) {
        return Vec::new();
    }
    let mut command = Command::new(gh);
    command
        .args([
            "pr",
            "list",
            "--json",
            "number,title,state,headRefName,baseRefName,url",
            "--limit",
            "100",
        ])
        .current_dir(root)
        .stdin(Stdio::null());
    proxy_env.apply_std(&mut command);
    let output = match command.output() {
        Ok(output) => output,
        Err(_) => return Vec::new(),
    };
    if !output.status.success() {
        return Vec::new();
    }
    parse_records(&output.stdout)
}

/// Whether the repository's `origin` remote points at GitHub.
fn origin_is_github(root: &Path) -> bool {
    origin_remote_url(root).is_some_and(|url| url.to_ascii_lowercase().contains("github.com"))
}

/// Parse one `gh pr list` document, rejecting the whole read when any entry is unusable.
fn parse_records(raw: &[u8]) -> Vec<PullRequestRecord> {
    let Ok(Value::Array(items)) = serde_json::from_slice::<Value>(raw) else {
        return Vec::new();
    };
    let mut pull_requests = Vec::with_capacity(items.len());
    for item in &items {
        let Some(pull_request) = parse_pull_request(item) else {
            return Vec::new();
        };
        pull_requests.push(pull_request);
    }
    records_in_stack_order(&pull_requests)
}

fn parse_pull_request(value: &Value) -> Option<GhPullRequest> {
    Some(GhPullRequest {
        number: value.get("number")?.as_i64()?,
        title: value.get("title")?.as_str()?.to_owned(),
        state: value.get("state")?.as_str()?.to_owned(),
        head_branch: value.get("headRefName")?.as_str()?.to_owned(),
        base_branch: value.get("baseRefName")?.as_str()?.to_owned(),
        url: value.get("url")?.as_str()?.to_owned(),
    })
}

/// Project parsed entries onto wire records ordered from the base pull request to the tip.
fn records_in_stack_order(pull_requests: &[GhPullRequest]) -> Vec<PullRequestRecord> {
    let mut records: Vec<PullRequestRecord> = pull_requests
        .iter()
        .enumerate()
        .map(|(index, pull_request)| PullRequestRecord {
            number: pull_request.number,
            title: pull_request.title.clone(),
            state: wire_state(&pull_request.state),
            head_branch: pull_request.head_branch.clone(),
            base_branch: pull_request.base_branch.clone(),
            stack_order: stack_order(index, pull_requests),
            url: pull_request.url.clone(),
        })
        .collect();
    records.sort_by_key(|record| (record.stack_order, record.number));
    records
}

/// Position of one pull request in its base-to-head chain, counting from one.
///
/// Each ancestor whose head branch equals the current base moves the pull request one step up the
/// stack. A base that names no listed head starts a chain, and a repeated entry cuts the walk so a
/// hand-edited stack cannot loop.
fn stack_order(index: usize, pull_requests: &[GhPullRequest]) -> i64 {
    let mut order = 1i64;
    let mut current = index;
    let mut visited = vec![index];
    while let Some(parent) = pull_requests
        .iter()
        .position(|candidate| candidate.head_branch == pull_requests[current].base_branch)
    {
        if visited.contains(&parent) {
            break;
        }
        visited.push(parent);
        current = parent;
        order += 1;
    }
    order
}
