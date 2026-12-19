//! Behavior tests for read-only local branch listing.
//!
//! Every case drives `braid_git::list_local_branches` against a real temporary Git repository with
//! an isolated home and explicit commit/checkout dates, so recency assertions are deterministic.

use std::path::PathBuf;
use std::process::{Command, Output};

use braid_git::{LocalBranch, list_local_branches, repository_default_branch};
use braid_protocol::error::ErrorCode;

struct Repo {
    _dir: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
}

impl Repo {
    fn init(branch: &str) -> Self {
        let dir = tempfile::tempdir().expect("temporary repository");
        let root = dir.path().join("repo");
        let home = dir.path().join("home");
        std::fs::create_dir_all(&root).expect("create repo dir");
        std::fs::create_dir_all(&home).expect("create isolated home");
        let repo = Self {
            _dir: dir,
            root,
            home,
        };
        repo.git(&["init", "-q", "-b", branch]);
        repo.git(&["config", "commit.gpgsign", "false"]);
        repo
    }

    fn run_env(&self, args: &[&str], environment: &[(&str, &str)]) -> Output {
        let mut command = Command::new("git");
        command
            .args([
                "-c",
                "user.name=Braid Test",
                "-c",
                "user.email=test@braid.local",
            ])
            .arg("-C")
            .arg(&self.root)
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", self.home.join("global.gitconfig"))
            .env("HOME", &self.home);
        for (key, value) in environment {
            command.env(key, value);
        }
        command.output().expect("spawn git")
    }

    fn git_env(&self, args: &[&str], environment: &[(&str, &str)]) -> String {
        let output = self.run_env(args, environment);
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout)
            .expect("utf8 git output")
            .trim()
            .to_owned()
    }

    fn git(&self, args: &[&str]) -> String {
        self.git_env(args, &[])
    }

    /// Create one empty commit with a fixed committer and author timestamp.
    fn commit_at(&self, message: &str, unix: i64) -> String {
        let date = format!("@{unix} +0000");
        self.git_env(
            &["commit", "-q", "--allow-empty", "-m", message],
            &[("GIT_COMMITTER_DATE", &date), ("GIT_AUTHOR_DATE", &date)],
        );
        self.git(&["rev-parse", "HEAD"])
    }

    /// Switch branches at a fixed reflog timestamp.
    fn checkout_at(&self, args: &[&str], unix: i64) {
        let date = format!("@{unix} +0000");
        self.git_env(args, &[("GIT_COMMITTER_DATE", &date)]);
    }
}

fn branch<'a>(branches: &'a [LocalBranch], name: &str) -> &'a LocalBranch {
    branches
        .iter()
        .find(|branch| branch.name == name)
        .unwrap_or_else(|| panic!("branch {name} missing from {branches:?}"))
}

#[test]
fn default_branch_prefers_origin_head_then_main_or_master() {
    let repo = Repo::init("main");
    repo.commit_at("base", 1_700_000_000);
    repo.git(&["branch", "feature"]);
    repo.git(&["branch", "trunk"]);

    let branches = list_local_branches(&repo.root).expect("list branches");
    assert!(branch(&branches, "main").is_default, "main is the default");
    assert!(!branch(&branches, "feature").is_default);
    assert!(!branch(&branches, "trunk").is_default);

    // `origin/HEAD` names the remote's default branch and wins over the `main` convention.
    let head = repo.git(&["rev-parse", "HEAD"]);
    repo.git(&["update-ref", "refs/remotes/origin/trunk", &head]);
    repo.git(&[
        "symbolic-ref",
        "refs/remotes/origin/HEAD",
        "refs/remotes/origin/trunk",
    ]);
    let branches = list_local_branches(&repo.root).expect("list branches");
    assert!(
        branch(&branches, "trunk").is_default,
        "origin/HEAD selects trunk"
    );
    assert!(!branch(&branches, "main").is_default);
    assert!(!branch(&branches, "feature").is_default);

    // Without an origin, a `master` repository falls back to its conventional default branch.
    let master = Repo::init("master");
    master.commit_at("base", 1_700_000_000);
    master.git(&["branch", "side"]);
    let branches = list_local_branches(&master.root).expect("list branches");
    assert!(branch(&branches, "master").is_default);
    assert!(!branch(&branches, "side").is_default);
}

#[test]
fn reflog_checkout_time_wins_over_committerdate_and_unused_branches_fall_back() {
    let repo = Repo::init("main");
    repo.commit_at("base", 1_700_000_100);
    // `legacy` shares the base commit but is never checked out.
    repo.git(&["branch", "legacy"]);

    // A fresh branch whose commit exists with a distinct committer date but no checkout reflog.
    let date = "@1700000200 +0000";
    let work_commit = repo.git_env(
        &["commit-tree", "HEAD^{tree}", "-p", "HEAD", "-m", "work"],
        &[("GIT_COMMITTER_DATE", date), ("GIT_AUTHOR_DATE", date)],
    );
    repo.git(&["update-ref", "refs/heads/work", &work_commit]);

    repo.checkout_at(&["checkout", "-q", "-b", "feature"], 1_700_009_000);
    repo.checkout_at(&["checkout", "-q", "main"], 1_700_009_100);
    repo.checkout_at(&["checkout", "-q", "feature"], 1_700_009_200);

    let branches = list_local_branches(&repo.root).expect("list branches");

    let feature = branch(&branches, "feature");
    assert_eq!(feature.last_used_source, "reflog");
    assert_eq!(
        feature.last_used_at,
        Some(1_700_009_200),
        "the newest checkout reflog entry wins"
    );

    let legacy = branch(&branches, "legacy");
    assert_eq!(legacy.last_used_source, "commit");
    assert_eq!(legacy.last_used_at, Some(1_700_000_100));

    let work = branch(&branches, "work");
    assert_eq!(
        work.last_used_source, "commit",
        "a branch never checked out falls back to its committer date"
    );
    assert_eq!(work.last_used_at, Some(1_700_000_200));

    assert!(
        feature.last_used_at > legacy.last_used_at,
        "a recent checkout sorts ahead of an untouched branch"
    );
    assert!(
        feature.last_used_at > work.last_used_at,
        "a recent checkout sorts ahead of a newer commit date"
    );
}

#[test]
fn repository_with_only_develop_marks_it_default() {
    let repo = Repo::init("develop");
    repo.commit_at("base", 1_700_000_000);
    repo.git(&["branch", "ai-workflow/feature"]);

    let branches = list_local_branches(&repo.root).expect("list branches");
    assert!(
        branch(&branches, "develop").is_default,
        "the current branch is the default when no conventional default exists"
    );
    assert!(!branch(&branches, "ai-workflow/feature").is_default);
    assert_eq!(
        repository_default_branch(&repo.root).expect("resolve default"),
        Some("develop".to_owned())
    );
}

#[test]
fn detached_head_with_only_develop_has_no_default() {
    let repo = Repo::init("develop");
    repo.commit_at("base", 1_700_000_000);
    repo.git(&["branch", "-m", "develop"]);
    let head = repo.git(&["rev-parse", "HEAD"]);
    repo.git(&["checkout", "-q", "--detach", &head]);

    let branches = list_local_branches(&repo.root).expect("list branches");
    assert!(
        !branch(&branches, "develop").is_default,
        "a detached HEAD is not a symbolic branch and assigns no default"
    );
    assert_eq!(
        repository_default_branch(&repo.root).expect("resolve default"),
        None
    );
}

#[test]
fn missing_repository_reports_git_error_while_empty_repository_lists_nothing() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let not_repo = dir.path().join("plain");
    std::fs::create_dir_all(&not_repo).expect("create plain directory");
    let error = list_local_branches(&not_repo).expect_err("a plain directory is not a repository");
    assert_eq!(error.code(), ErrorCode::GitUnavailable);
    let error =
        repository_default_branch(&not_repo).expect_err("a plain directory is not a repository");
    assert_eq!(error.code(), ErrorCode::GitUnavailable);

    let empty = Repo::init("main");
    let branches = list_local_branches(&empty.root).expect("an initialized repository is readable");
    assert!(branches.is_empty(), "an unborn repository has no branches");
}
