#![cfg(unix)]

//! Read-only, bounded forge reads through the public port, driven by fake `gh` scripts.
//! Traceability: REQ-011/AC-014, REQ-012/AC-015.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use braid_core::ports::{
    ForgeIssueContextRequest, ForgeMergeRequest, ForgePullRequestContextRequest, ForgeReadPort,
    ForgeReadRequest,
};
use braid_git::GitForgeReadService;
use braid_protocol::error::ErrorCode;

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

const PR_VIEW_JSON: &str = r#"{"number":7,"title":"Ledger fix","body":"Fixes ledger drift","url":"https://github.com/o/r/pull/7","state":"OPEN","author":{"login":"alice"},"headRefName":"feat/ledger","baseRefName":"main","updatedAt":"2026-12-18T00:00:00Z","additions":12,"deletions":3,"changedFiles":2,"files":[{"path":"src/a.rs","additions":10,"deletions":1},{"path":"src/b.rs","additions":2,"deletions":2}],"statusCheckRollup":[{"name":"build","status":"COMPLETED","conclusion":"SUCCESS"},{"context":"lint","state":"FAILURE"}]}"#;

const ISSUE_VIEW_JSON: &str = r#"{"number":9,"title":"Fix search","body":"Search returns stale results after refresh","url":"https://github.com/o/r/issues/9","state":"OPEN","author":{"login":"bob"},"labels":[{"name":"bug"},{"name":"sidebar"}],"comments":[{"author":{"login":"carol"},"body":"Reproduced locally"}]}"#;

fn context_gh(dir: &Path, extra: &str) -> PathBuf {
    executable_script(
        dir,
        "gh-context",
        &format!(
            "case \"$1 $2\" in\n\
             \"pr view\") printf '%s\\n' '{PR_VIEW_JSON}' ;;\n\
             \"pr diff\") printf '%s\\n' 'diff --git a/src/a.rs b/src/a.rs\\n+let x = 1;' ;;\n\
             \"issue view\") printf '%s\\n' '{ISSUE_VIEW_JSON}' ;;\n\
             \"pr merge\") {extra} ;;\n\
             esac"
        ),
    )
}

#[tokio::test]
async fn forge_read_collects_bounded_pull_request_review_context() {
    let dir = repository("https://github.com/o/r.git");
    let gh = context_gh(dir.path(), "exit 0");
    let service = GitForgeReadService::with_gh_executable(gh);
    let context = service
        .pull_request_context(ForgePullRequestContextRequest {
            project_id: "p-forge".to_owned(),
            repository_root: dir.path().to_path_buf(),
            number: 7,
        })
        .await
        .expect("review context");

    assert_eq!(context.number, 7);
    assert_eq!(context.title, "Ledger fix");
    assert_eq!(context.body, "Fixes ledger drift");
    assert_eq!(context.author, "alice");
    assert_eq!(context.head_branch, "feat/ledger");
    assert_eq!(context.base_branch, "main");
    assert_eq!(context.additions, 12);
    assert_eq!(context.deletions, 3);
    assert_eq!(context.changed_files, 2);
    assert_eq!(context.state, braid_protocol::http::PullRequestState::Open);
    assert_eq!(context.files.len(), 2);
    assert_eq!(context.files[0].path, "src/a.rs");
    assert_eq!(context.files[0].additions, 10);
    assert!(
        context.diff.contains("+let x = 1;"),
        "diff must come from `gh pr diff`"
    );
    assert_eq!(context.checks.len(), 2);
    assert_eq!(context.checks[0].name, "build");
    assert_eq!(context.checks[0].status, "success");
    assert_eq!(context.checks[1].name, "lint");
    assert_eq!(context.checks[1].status, "failure");
}

#[tokio::test]
async fn forge_read_collects_issue_research_context() {
    let dir = repository("https://github.com/o/r.git");
    let gh = context_gh(dir.path(), "exit 0");
    let service = GitForgeReadService::with_gh_executable(gh);
    let context = service
        .issue_context(ForgeIssueContextRequest {
            project_id: "p-forge".to_owned(),
            repository_root: dir.path().to_path_buf(),
            number: 9,
        })
        .await
        .expect("issue context");

    assert_eq!(context.number, 9);
    assert_eq!(context.title, "Fix search");
    assert_eq!(context.body, "Search returns stale results after refresh");
    assert_eq!(context.author, "bob");
    assert_eq!(context.state, "open");
    assert_eq!(context.labels, vec!["bug", "sidebar"]);
    assert_eq!(context.comments.len(), 1);
    assert_eq!(context.comments[0].author, "carol");
    assert_eq!(context.comments[0].body, "Reproduced locally");
}

#[tokio::test]
async fn forge_read_bounds_large_context_fields() {
    let dir = repository("https://github.com/o/r.git");
    let big_body = "x".repeat(40_000);
    let big_diff = "y".repeat(100_000);
    let files: Vec<String> = (0..300)
        .map(|index| format!("{{\"path\":\"src/f{index}.rs\",\"additions\":1,\"deletions\":0}}"))
        .collect();
    let comments: Vec<String> = (0..80)
        .map(|index| format!("{{\"author\":{{\"login\":\"u{index}\"}},\"body\":\"c{index}\"}}"))
        .collect();
    let view_json = format!(
        "{{\"number\":7,\"title\":\"Big\",\"body\":\"{big_body}\",\"url\":\"https://github.com/o/r/pull/7\",\"state\":\"OPEN\",\"headRefName\":\"h\",\"baseRefName\":\"main\",\"files\":[{}]}}",
        files.join(",")
    );
    let issue_json = format!(
        "{{\"number\":9,\"title\":\"Big issue\",\"body\":\"{big_body}\",\"labels\":[],\"comments\":[{}]}}",
        comments.join(",")
    );
    let view_path = dir.path().join("view.json");
    let issue_path = dir.path().join("issue.json");
    let diff_path = dir.path().join("diff.txt");
    std::fs::write(&view_path, view_json).expect("view fixture");
    std::fs::write(&issue_path, issue_json).expect("issue fixture");
    std::fs::write(&diff_path, big_diff).expect("diff fixture");
    let gh = executable_script(
        dir.path(),
        "gh-big-context",
        &format!(
            "case \"$1 $2\" in\n\
             \"pr view\") cat '{}' ;;\n\
             \"pr diff\") cat '{}' ;;\n\
             \"issue view\") cat '{}' ;;\n\
             esac",
            view_path.display(),
            diff_path.display(),
            issue_path.display()
        ),
    );
    let service = GitForgeReadService::with_gh_executable(gh);
    let pr = service
        .pull_request_context(ForgePullRequestContextRequest {
            project_id: "p-forge".to_owned(),
            repository_root: dir.path().to_path_buf(),
            number: 7,
        })
        .await
        .expect("bounded pr context");
    assert!(pr.body.len() <= 16 * 1024, "body must be bounded");
    assert!(pr.diff.len() <= 64 * 1024, "diff must be bounded");
    assert_eq!(pr.files.len(), 200, "file list must be bounded");

    let issue = service
        .issue_context(ForgeIssueContextRequest {
            project_id: "p-forge".to_owned(),
            repository_root: dir.path().to_path_buf(),
            number: 9,
        })
        .await
        .expect("bounded issue context");
    assert!(issue.body.len() <= 16 * 1024, "body must be bounded");
    assert_eq!(issue.comments.len(), 50, "comment list must be bounded");
}

#[tokio::test]
async fn forge_merge_runs_squash_and_classifies_failures() {
    let dir = repository("https://github.com/o/r.git");
    let args_path = dir.path().join("merge-args.txt");
    let gh = context_gh(
        dir.path(),
        &format!("printf '%s\\n' \"$@\" > '{}'\nexit 0", args_path.display()),
    );
    let service = GitForgeReadService::with_gh_executable(gh);
    service
        .merge_pull_request(ForgeMergeRequest {
            project_id: "p-forge".to_owned(),
            repository_root: dir.path().to_path_buf(),
            number: 7,
        })
        .await
        .expect("merge succeeds");
    let args = std::fs::read_to_string(args_path).expect("merge arguments");
    let args: Vec<&str> = args.lines().collect();
    assert_eq!(args, vec!["pr", "merge", "7", "--squash"]);

    let missing = context_gh(
        dir.path(),
        "echo 'GraphQL: Could not resolve to a PullRequest with the number of 99.' >&2\nexit 1",
    );
    let error = GitForgeReadService::with_gh_executable(missing)
        .merge_pull_request(ForgeMergeRequest {
            project_id: "p-forge".to_owned(),
            repository_root: dir.path().to_path_buf(),
            number: 99,
        })
        .await
        .expect_err("missing pull request fails");
    assert_eq!(error.code, ErrorCode::NotFound);

    let conflict = context_gh(
        dir.path(),
        "echo 'Pull request is not mergeable: merge conflict' >&2\nexit 1",
    );
    let error = GitForgeReadService::with_gh_executable(conflict)
        .merge_pull_request(ForgeMergeRequest {
            project_id: "p-forge".to_owned(),
            repository_root: dir.path().to_path_buf(),
            number: 7,
        })
        .await
        .expect_err("conflict fails");
    assert_eq!(error.code, ErrorCode::InvalidState);
}
