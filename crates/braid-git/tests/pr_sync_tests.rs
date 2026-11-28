#![cfg(unix)]

//! Read-only `gh` PR Stack sync through the public port, driven by a fake executable and a real
//! temporary Git repository.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use braid_core::ports::{PullRequestPort, PullRequestSyncRequest};
use braid_git::GitPullRequestService;
use braid_protocol::http::PullRequestState;

fn git(dir: &Path, arguments: &[&str]) {
    let status = Command::new("git")
        .args(arguments)
        .current_dir(dir)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .expect("git must be installed");
    assert!(status.success(), "git {arguments:?} failed");
}

fn repository(origin: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("temporary repository");
    git(dir.path(), &["init", "-q"]);
    git(dir.path(), &["remote", "add", "origin", origin]);
    dir
}

fn executable_script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write fake gh");
    let mut permissions = std::fs::metadata(&path)
        .expect("fake gh metadata")
        .permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&path, permissions).expect("make fake gh executable");
    path
}

fn request(root: &Path) -> PullRequestSyncRequest {
    PullRequestSyncRequest {
        project_id: "proj-1".to_owned(),
        thread_id: "thread-1".to_owned(),
        repository_root: root.to_path_buf(),
    }
}

const STACKED_JSON: &str = r#"[
  {"number":1,"title":"a","state":"OPEN","headRefName":"feat/a","baseRefName":"main","url":"https://github.com/o/r/pull/1"},
  {"number":2,"title":"b","state":"OPEN","headRefName":"feat/b","baseRefName":"feat/a","url":"https://github.com/o/r/pull/2"}
]"#;

#[tokio::test]
async fn fake_gh_returns_both_stacked_records_in_stack_order() {
    let dir = repository("https://github.com/o/r.git");
    let gh = executable_script(
        dir.path(),
        "gh-stacked",
        &format!("printf '%s\\n' '{STACKED_JSON}'"),
    );
    let records = GitPullRequestService::with_gh_executable(gh)
        .sync(request(dir.path()))
        .await
        .expect("a valid GitHub repository must sync");

    assert_eq!(records.len(), 2);
    assert_eq!(records[0].number, 1);
    assert_eq!(records[0].stack_order, 1);
    assert_eq!(records[0].head_branch, "feat/a");
    assert_eq!(records[0].base_branch, "main");
    assert_eq!(records[0].url, "https://github.com/o/r/pull/1");
    assert_eq!(records[0].state, PullRequestState::Open);
    assert_eq!(records[1].number, 2);
    assert_eq!(records[1].stack_order, 2);
    assert_eq!(records[1].head_branch, "feat/b");
    assert_eq!(records[1].base_branch, "feat/a");
    assert_eq!(records[1].url, "https://github.com/o/r/pull/2");
    assert_eq!(records[1].state, PullRequestState::Open);
}

#[tokio::test]
async fn missing_gh_executable_degrades_to_empty_records() {
    let dir = repository("https://github.com/o/r.git");
    let missing = dir.path().join("gh-does-not-exist");
    let records = GitPullRequestService::with_gh_executable(missing)
        .sync(request(dir.path()))
        .await
        .expect("a missing gh must not fail the sync");
    assert!(records.is_empty());
}

#[tokio::test]
async fn unauthenticated_gh_degrades_to_empty_records() {
    let dir = repository("https://github.com/o/r.git");
    let gh = executable_script(
        dir.path(),
        "gh-unauthenticated",
        "echo 'authentication required: run gh auth login' >&2\nexit 1",
    );
    let records = GitPullRequestService::with_gh_executable(gh)
        .sync(request(dir.path()))
        .await
        .expect("an unauthenticated gh must not fail the sync");
    assert!(records.is_empty());
}

#[tokio::test]
async fn non_github_remote_degrades_to_empty_records() {
    let dir = repository("https://gitlab.com/o/r.git");
    let gh = executable_script(
        dir.path(),
        "gh-gitlab",
        &format!("printf '%s\\n' '{STACKED_JSON}'"),
    );
    let records = GitPullRequestService::with_gh_executable(gh)
        .sync(request(dir.path()))
        .await
        .expect("a non-GitHub remote must not fail the sync");
    assert!(records.is_empty());
}

#[tokio::test]
async fn gh_states_map_to_wire_states() {
    let dir = repository("https://github.com/o/r.git");
    let json = r#"[
      {"number":1,"title":"d","state":"DRAFT","headRefName":"draft","baseRefName":"main","url":"u1"},
      {"number":2,"title":"m","state":"MERGED","headRefName":"merged","baseRefName":"main","url":"u2"},
      {"number":3,"title":"c","state":"CLOSED","headRefName":"closed","baseRefName":"main","url":"u3"},
      {"number":4,"title":"x","state":"REOPENED","headRefName":"unknown","baseRefName":"main","url":"u4"}
    ]"#;
    let gh = executable_script(dir.path(), "gh-states", &format!("printf '%s\\n' '{json}'"));
    let records = GitPullRequestService::with_gh_executable(gh)
        .sync(request(dir.path()))
        .await
        .expect("state mapping must not fail");
    let states: Vec<PullRequestState> = records.iter().map(|record| record.state).collect();
    assert_eq!(
        states,
        vec![
            PullRequestState::Draft,
            PullRequestState::Merged,
            PullRequestState::Closed,
            PullRequestState::Unknown,
        ]
    );
}
