#![cfg(unix)]

//! Read-only, bounded forge reads through the public port, driven by fake `gh` scripts.
//! Traceability: REQ-011/AC-014, REQ-012/AC-015.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use braid_core::ports::{ForgeReadPort, ForgeReadRequest};
use braid_git::GitForgeReadService;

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

fn request(root: &Path) -> ForgeReadRequest {
    ForgeReadRequest {
        project_id: "p-forge".to_owned(),
        repository_root: root.to_path_buf(),
    }
}

const PRS_JSON: &str = r#"[
  {"number":5,"title":"Sidebar search","state":"OPEN","isDraft":false,"headRefName":"feat/search","baseRefName":"main","url":"https://github.com/o/r/pull/5"},
  {"number":6,"title":"Draft panel","state":"OPEN","isDraft":true,"headRefName":"feat/panel","baseRefName":"feat/search","url":"https://github.com/o/r/pull/6"}
]"#;

const ISSUES_JSON: &str = r#"[
  {"number":9,"title":"Fix search","labels":["bug","sidebar"],"url":"https://github.com/o/r/issues/9"},
  {"number":10,"title":"Add usage page","labels":[],"url":"https://github.com/o/r/issues/10"}
]"#;

#[tokio::test]
async fn forge_read_returns_pull_request_identity_state_branches_and_link() {
    let dir = repository("https://github.com/o/r.git");
    let args_path = dir.path().join("pr-args.txt");
    let gh = executable_script(
        dir.path(),
        "gh-prs",
        &format!(
            "printf '%s\\n' \"$@\" > '{}'\nprintf '%s\\n' '{PRS_JSON}'",
            args_path.display()
        ),
    );
    let service = GitForgeReadService::with_gh_executable(gh);
    let records = service
        .pull_requests(request(dir.path()))
        .await
        .expect("a valid GitHub repository must yield pull requests");

    assert_eq!(records.len(), 2);
    assert_eq!(records[0].number, 5);
    assert_eq!(records[0].title, "Sidebar search");
    assert_eq!(
        records[0].state,
        braid_protocol::http::PullRequestState::Open
    );
    assert_eq!(records[0].head_branch, "feat/search");
    assert_eq!(records[0].base_branch, "main");
    assert_eq!(records[0].url, "https://github.com/o/r/pull/5");
    assert_eq!(
        records[1].state,
        braid_protocol::http::PullRequestState::Draft,
        "a GitHub draft is an OPEN pull request whose isDraft field is true"
    );

    let args = std::fs::read_to_string(args_path).expect("recorded gh arguments");
    assert!(
        args.lines().any(|argument| argument.contains("isDraft")),
        "the gh invocation must request the isDraft field: {args:?}"
    );
}

#[tokio::test]
async fn forge_read_returns_issue_number_title_labels_and_link() {
    let dir = repository("https://github.com/o/r.git");
    let gh = executable_script(
        dir.path(),
        "gh-issues",
        &format!("printf '%s\\n' '{ISSUES_JSON}'"),
    );
    let service = GitForgeReadService::with_gh_executable(gh);
    let issues = service
        .issues(request(dir.path()))
        .await
        .expect("a valid GitHub repository must yield issues");

    assert_eq!(issues.len(), 2);
    assert_eq!(issues[0].number, 9);
    assert_eq!(issues[0].title, "Fix search");
    assert_eq!(issues[0].labels, vec!["bug", "sidebar"]);
    assert_eq!(issues[0].url, "https://github.com/o/r/issues/9");
    assert_eq!(issues[1].number, 10);
    assert!(issues[1].labels.is_empty());
}

const OBJECT_LABEL_ISSUES_JSON: &str = r#"[
  {"number":11,"title":"Object labels","labels":[{"id":"LA_1","name":"bug","description":"Something is broken","color":"d73a4a"},{"id":"LA_2","name":"sidebar","description":null,"color":"0e8a16"}],"url":"https://github.com/o/r/issues/11"}
]"#;

#[tokio::test]
async fn forge_read_reads_github_label_objects_by_name() {
    let dir = repository("https://github.com/o/r.git");
    let gh = executable_script(
        dir.path(),
        "gh-object-issues",
        &format!("printf '%s\\n' '{OBJECT_LABEL_ISSUES_JSON}'"),
    );
    let service = GitForgeReadService::with_gh_executable(gh);
    let issues = service
        .issues(request(dir.path()))
        .await
        .expect("gh returns labels as objects with id, name, description and color");

    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0].number, 11);
    assert_eq!(issues[0].title, "Object labels");
    assert_eq!(
        issues[0].labels,
        vec!["bug".to_owned(), "sidebar".to_owned()],
        "the label name is the visible summary, not the object"
    );
}

fn many_rows(kind: &str, count: usize) -> String {
    let mut rows = Vec::new();
    for index in 1..=count {
        rows.push(if kind == "pr" {
            format!(
                "{{\"number\":{index},\"title\":\"row {index}\",\"state\":\"OPEN\",\"headRefName\":\"head\",\"baseRefName\":\"main\",\"url\":\"https://github.com/o/r/pull/{index}\"}}"
            )
        } else {
            format!(
                "{{\"number\":{index},\"title\":\"row {index}\",\"labels\":[\"kind\"],\"url\":\"https://github.com/o/r/issues/{index}\"}}"
            )
        });
    }
    format!("[{}]", rows.join(","))
}

#[tokio::test]
async fn forge_read_is_bounded_to_fifty_rows() {
    for (kind, issues) in [("pr", false), ("issue", true)] {
        let dir = repository("https://github.com/o/r.git");
        let json = many_rows(if issues { "issue" } else { "pr" }, 60);
        let gh = executable_script(
            dir.path(),
            &format!("gh-many-{kind}"),
            &format!("printf '%s\\n' '{json}'"),
        );
        let service = GitForgeReadService::with_gh_executable(gh);
        let req = request(dir.path());
        if issues {
            let rows = service.issues(req).await.expect("bounded issues");
            assert_eq!(rows.len(), 50, "issues must be bounded to fifty");
        } else {
            let rows = service.pull_requests(req).await.expect("bounded PRs");
            assert_eq!(rows.len(), 50, "pull requests must be bounded to fifty");
        }
    }
}

fn large_output_rows(kind: &str, count: usize) -> String {
    let title = "row ".to_owned() + &"x".repeat(4000);
    let mut rows = Vec::new();
    for index in 1..=count {
        rows.push(if kind == "pr" {
            format!(
                "{{\"number\":{index},\"title\":\"{title}\",\"state\":\"OPEN\",\"isDraft\":false,\"headRefName\":\"head\",\"baseRefName\":\"main\",\"url\":\"https://github.com/o/r/pull/{index}\"}}"
            )
        } else {
            format!(
                "{{\"number\":{index},\"title\":\"{title}\",\"labels\":[{{\"id\":\"LA_1\",\"name\":\"kind\",\"description\":\"long label\",\"color\":\"d73a4a\"}}],\"url\":\"https://github.com/o/r/issues/{index}\"}}"
            )
        });
    }
    format!("[{}]", rows.join(","))
}

#[tokio::test]
async fn forge_read_drains_large_output_and_requests_the_bounded_page() {
    for (kind, issues) in [("pr", false), ("issue", true)] {
        let dir = repository("https://github.com/o/r.git");
        let rows_path = dir.path().join(format!("large-{kind}.json"));
        let rows_json = large_output_rows(kind, 60);
        assert!(
            rows_json.len() > 128 * 1024,
            "fixture must exceed the OS pipe buffer"
        );
        std::fs::write(&rows_path, &rows_json).expect("large forge fixture");
        let args_path = dir.path().join(format!("large-{kind}-args.txt"));
        let gh = executable_script(
            dir.path(),
            &format!("gh-large-{kind}"),
            &format!(
                "printf '%s\\n' \"$@\" > '{}'\ncat '{}'",
                args_path.display(),
                rows_path.display()
            ),
        );
        let service = GitForgeReadService::with_gh_executable(gh);
        let req = request(dir.path());
        let count = if issues {
            service
                .issues(req)
                .await
                .expect("a large issue document must be drained, not time out")
                .len()
        } else {
            service
                .pull_requests(req)
                .await
                .expect("a large pull request document must be drained, not time out")
                .len()
        };
        assert_eq!(count, 50, "{kind} rows must stay bounded to fifty");

        let args = std::fs::read_to_string(&args_path).expect("recorded gh arguments");
        let args: Vec<&str> = args.split_whitespace().collect();
        let limit = args.iter().position(|argument| *argument == "--limit");
        assert_eq!(
            limit.and_then(|index| args.get(index + 1)).copied(),
            Some("50"),
            "{kind} gh invocation must request --limit 50: {args:?}"
        );
    }
}

async fn assert_degraded(gh: PathBuf, root: &Path) {
    let service = GitForgeReadService::with_gh_executable(gh);
    assert_degraded_service(&service, root).await;
}

async fn assert_degraded_service(service: &GitForgeReadService, root: &Path) {
    let req = request(root);
    match service.pull_requests(req.clone()).await {
        Ok(rows) => assert!(
            rows.is_empty() || rows.len() <= 50,
            "degraded PR read must stay bounded"
        ),
        Err(error) => assert!(
            !error.to_string().is_empty(),
            "an error must explain itself"
        ),
    }
    match service.issues(req).await {
        Ok(rows) => assert!(
            rows.is_empty() || rows.len() <= 50,
            "degraded issue read must stay bounded"
        ),
        Err(error) => assert!(
            !error.to_string().is_empty(),
            "an error must explain itself"
        ),
    }
}

#[tokio::test]
async fn forge_failures_degrade_without_a_failed_page() {
    let github = repository("https://github.com/o/r.git");
    let missing = github.path().join("gh-does-not-exist");
    assert_degraded(missing, github.path()).await;

    let unauthenticated = executable_script(
        github.path(),
        "gh-unauthenticated",
        "echo 'authentication required: run gh auth login' >&2\nexit 1",
    );
    assert_degraded(unauthenticated, github.path()).await;

    let malformed = executable_script(github.path(), "gh-malformed", "printf '%s\\n' 'not json'");
    assert_degraded(malformed, github.path()).await;

    let timeout = executable_script(github.path(), "gh-timeout", "sleep 30");
    let service = GitForgeReadService::with_gh_executable(timeout)
        .with_timeout(std::time::Duration::from_millis(100));
    assert_degraded_service(&service, github.path()).await;

    let other = repository("https://gitlab.com/o/r.git");
    let gh = executable_script(
        other.path(),
        "gh-non-github",
        &format!("printf '%s\\n' '{PRS_JSON}'"),
    );
    assert_degraded(gh, other.path()).await;
}

#[tokio::test]
async fn manual_refresh_re_reads_the_forge() {
    let dir = repository("https://github.com/o/r.git");
    let counter = dir.path().join("reads.txt");
    let gh = executable_script(
        dir.path(),
        "gh-refresh",
        &format!(
            "echo read >> '{}'\nprintf '%s\\n' '{}'",
            counter.display(),
            PRS_JSON
        ),
    );
    let service = GitForgeReadService::with_gh_executable(gh);
    let first = service
        .pull_requests(request(dir.path()))
        .await
        .expect("first read");
    assert_eq!(first.len(), 2);
    let second = service
        .pull_requests(request(dir.path()))
        .await
        .expect("refresh");
    assert_eq!(second.len(), 2);
    let reads = std::fs::read_to_string(counter).expect("read counter");
    assert_eq!(reads.lines().count(), 2, "refresh must re-read gh");
}
