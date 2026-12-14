//! Behavior tests for the read-only push observation.
//!
//! Every case drives `braid_git::push_preview` or `braid_git::checkout_progress` against a real
//! temporary Git repository whose remote refs are seeded with `git update-ref`, so the compare
//! base is exercised without any network access.

use std::path::PathBuf;
use std::process::{Command, Output};

use braid_git::{CheckoutProgress, checkout_progress, push_preview};

struct Repo {
    _dir: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
}

impl Repo {
    fn init() -> Self {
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
        repo.git(&["init", "-q", "-b", "main"]);
        repo.git(&["config", "commit.gpgsign", "false"]);
        repo
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new("git")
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
            .env("HOME", &self.home)
            .output()
            .expect("spawn git")
    }

    fn git(&self, args: &[&str]) -> String {
        let output = self.run(args);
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

    /// Commit one file and return the new commit's full SHA.
    fn commit(&self, name: &str, body: &str, message: &str) -> String {
        let file = self.root.join(name);
        std::fs::write(&file, body).expect("write tracked file");
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", message]);
        self.git(&["rev-parse", "HEAD"])
    }

    fn track(&self, reference: &str, sha: &str) {
        self.git(&["update-ref", reference, sha]);
    }
}

fn set_upstream(repo: &Repo, branch: &str, remote_ref: &str) {
    repo.git(&["config", &format!("branch.{branch}.remote"), "origin"]);
    repo.git(&[
        "config",
        &format!("branch.{branch}.merge"),
        &format!("refs/heads/{remote_ref}"),
    ]);
}

#[test]
fn preview_reports_the_commits_after_the_origin_ref() {
    let repo = Repo::init();
    let base = repo.commit("a.txt", "base\n", "base commit");
    repo.track("refs/remotes/origin/main", &base);
    let ahead = repo.commit("b.txt", "next\n", "second commit");

    let preview = push_preview(&repo.root, "main", 20).expect("push preview");
    assert_eq!(preview.branch, "main", "the branch is echoed unchanged");
    assert_eq!(preview.ahead, 1);
    assert!(!preview.has_more);
    assert_eq!(preview.commits.len(), 1);
    assert_eq!(preview.commits[0].subject, "second commit");
    assert_eq!(
        preview.commits[0].sha.len(),
        7,
        "the row carries the short SHA"
    );
    assert_eq!(
        preview.commits[0].sha,
        &ahead[..7],
        "the row names the commit HEAD points at"
    );
    assert!(
        preview.commits[0].committed_at > 1_000_000_000_000,
        "commit time is reported in milliseconds: {}",
        preview.commits[0].committed_at
    );
}

#[test]
fn preview_bounds_one_page_and_reports_more() {
    let repo = Repo::init();
    let base = repo.commit("a.txt", "base\n", "base commit");
    repo.track("refs/remotes/origin/main", &base);
    repo.commit("b.txt", "one\n", "first ahead");
    repo.commit("c.txt", "two\n", "second ahead");

    let preview = push_preview(&repo.root, "main", 1).expect("push preview");
    assert_eq!(preview.ahead, 2);
    assert!(
        preview.has_more,
        "one extra row proves more commits are ahead"
    );
    assert_eq!(preview.commits.len(), 1);
    assert_eq!(
        preview.commits[0].subject, "second ahead",
        "the page starts at HEAD"
    );
}

#[test]
fn preview_reports_nothing_ahead_without_remote_refs() {
    let repo = Repo::init();
    repo.commit("a.txt", "base\n", "base commit");

    let preview = push_preview(&repo.root, "main", 20).expect("push preview");
    assert_eq!(preview.branch, "main");
    assert_eq!(preview.ahead, 0);
    assert!(preview.commits.is_empty());
    assert!(!preview.has_more);
}

#[test]
fn preview_reports_nothing_ahead_for_an_empty_repository() {
    let repo = Repo::init();

    let preview = push_preview(&repo.root, "main", 20).expect("push preview");
    assert_eq!(preview.ahead, 0);
    assert!(preview.commits.is_empty());
    assert!(!preview.has_more);
}

#[test]
fn preview_falls_back_to_the_origin_head_symref() {
    let repo = Repo::init();
    let base = repo.commit("a.txt", "base\n", "base commit");
    repo.track("refs/remotes/origin/main", &base);
    // A branch with neither an upstream nor an `origin/feat` ref still compares against the
    // remote's default branch through the `origin/HEAD` symref.
    repo.git(&[
        "symbolic-ref",
        "refs/remotes/origin/HEAD",
        "refs/remotes/origin/main",
    ]);
    repo.git(&["checkout", "-q", "-b", "feat"]);
    repo.commit("b.txt", "next\n", "branch commit");

    let preview = push_preview(&repo.root, "feat", 20).expect("push preview");
    assert_eq!(preview.ahead, 1);
    assert_eq!(preview.commits.len(), 1);
    assert_eq!(preview.commits[0].subject, "branch commit");
}

#[test]
fn preview_keeps_a_subject_that_contains_the_field_separator() {
    let repo = Repo::init();
    let base = repo.commit("a.txt", "base\n", "base commit");
    repo.track("refs/remotes/origin/main", &base);
    repo.commit("b.txt", "next\n", "before \u{1f} after");

    let preview = push_preview(&repo.root, "main", 20).expect("push preview");
    assert_eq!(preview.commits.len(), 1);
    assert_eq!(preview.commits[0].subject, "before \u{1f} after");
    assert!(preview.commits[0].committed_at > 1_000_000_000_000);
}

#[test]
fn preview_prefers_the_configured_upstream_over_origin_branch() {
    let repo = Repo::init();
    let base = repo.commit("a.txt", "base\n", "base commit");
    let head = repo.commit("b.txt", "next\n", "head commit");
    // `origin/main` already contains `HEAD`, while the configured upstream lags one commit behind;
    // the upstream answer must win.
    repo.git(&["remote", "add", "origin", "https://example.invalid/r.git"]);
    repo.track("refs/remotes/origin/main", &head);
    repo.track("refs/remotes/origin/other", &base);
    set_upstream(&repo, "main", "other");

    let preview = push_preview(&repo.root, "main", 20).expect("push preview");
    assert_eq!(
        preview.ahead, 1,
        "the upstream answer differs from origin/main"
    );
    assert_eq!(preview.commits.len(), 1);
    assert_eq!(preview.commits[0].subject, "head commit");
}

#[test]
fn progress_reports_the_head_base_and_commits_ahead() {
    let repo = Repo::init();
    let base = repo.commit("a.txt", "base\n", "base commit");
    repo.track("refs/remotes/origin/main", &base);
    let head = repo.commit("b.txt", "next\n", "second commit");

    let progress = checkout_progress(&repo.root, "main").expect("checkout progress");
    assert_eq!(progress.head.as_deref(), Some(head.as_str()));
    assert_eq!(progress.base.as_deref(), Some(base.as_str()));
    assert_eq!(progress.ahead, 1);
    assert_eq!(progress.subject.as_deref(), Some("second commit"));
}

#[test]
fn progress_reports_an_empty_repository_as_absent() {
    let repo = Repo::init();

    let progress = checkout_progress(&repo.root, "main").expect("checkout progress");
    assert_eq!(progress, CheckoutProgress::default());
    assert!(progress.head.is_none());
    assert!(progress.base.is_none());
    assert!(progress.subject.is_none());
    assert_eq!(progress.ahead, 0);
}

#[test]
fn progress_reports_nothing_ahead_once_the_remote_ref_matches_head() {
    let repo = Repo::init();
    let base = repo.commit("a.txt", "base\n", "base commit");
    repo.track("refs/remotes/origin/main", &base);
    let head = repo.commit("b.txt", "next\n", "second commit");
    // Advancing the remote-tracking ref to `HEAD` is what a push leaves behind.
    repo.track("refs/remotes/origin/main", &head);

    let progress = checkout_progress(&repo.root, "main").expect("checkout progress");
    assert_eq!(progress.ahead, 0);
    assert_eq!(progress.base, progress.head);
    assert_eq!(progress.base.as_deref(), Some(head.as_str()));
}
