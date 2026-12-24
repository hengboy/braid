//! Behavior tests for explicit workspace commit and push.
//!
//! Every case drives `GitWorkspacePort::commit_workspace` or `push_workspace` against real
//! temporary Git repositories and a local bare origin, so no network is involved.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use braid_core::ports::{
    GitWorkspacePort, WorkspaceCommitRequest, WorkspacePushRequest, WorktreeRequest,
};
use braid_git::{GitWorkspace, GitWorkspaceConfig};
use braid_protocol::error::ErrorCode;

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

    fn output_at(&self, dir: &Path, args: &[&str]) -> Output {
        Command::new("git")
            .args([
                "-c",
                "user.name=Braid Test",
                "-c",
                "user.email=test@braid.local",
            ])
            .arg("-C")
            .arg(dir)
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", self.home.join("global.gitconfig"))
            .env("HOME", &self.home)
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
            .expect("spawn git")
    }

    fn git_at(&self, dir: &Path, args: &[&str]) -> String {
        let output = self.output_at(dir, args);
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
        self.git_at(&self.root, args)
    }

    fn commit(&self, name: &str, body: &str, message: &str) -> String {
        let file = self.root.join(name);
        if let Some(parent) = file.parent() {
            std::fs::create_dir_all(parent).expect("create parent dir");
        }
        std::fs::write(&file, body).expect("write tracked file");
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", message]);
        self.git(&["rev-parse", "HEAD"])
    }

    fn init_bare_origin(&self) -> PathBuf {
        let bare = self._dir.path().join("origin.git");
        std::fs::create_dir_all(&bare).expect("create bare origin dir");
        self.git_at(&bare, &["init", "--bare", "-q", "-b", "main"]);
        let bare_text = bare.to_string_lossy().into_owned();
        self.git(&["remote", "add", "origin", &bare_text]);
        bare
    }

    fn workspace(&self) -> GitWorkspace {
        let root = self._dir.path().join("worktrees");
        std::fs::create_dir_all(&root).expect("create worktrees root");
        GitWorkspace::new(GitWorkspaceConfig {
            worktrees_root: root,
            previous_worktrees_roots: Vec::new(),
        })
    }
}

async fn commit(
    workspace: &GitWorkspace,
    dir: &Path,
    message: &str,
) -> Result<braid_core::ports::WorkspaceCommitOutcome, braid_core::ports::PortError> {
    workspace
        .commit_workspace(WorkspaceCommitRequest {
            project_id: "project-1".to_owned(),
            worktree_path: dir.to_path_buf(),
            message: message.to_owned(),
        })
        .await
}

async fn push(
    workspace: &GitWorkspace,
    dir: &Path,
) -> Result<braid_core::ports::WorkspacePushOutcome, braid_core::ports::PortError> {
    workspace
        .push_workspace(WorkspacePushRequest {
            project_id: "project-1".to_owned(),
            worktree_path: dir.to_path_buf(),
        })
        .await
}

#[tokio::test]
async fn commit_stages_tracked_and_untracked_changes_and_returns_head() {
    let repo = Repo::init();
    repo.commit("tracked.txt", "base\n", "base commit");
    std::fs::write(repo.root.join("tracked.txt"), "changed\n").expect("modify tracked file");
    std::fs::write(repo.root.join("new.txt"), "untracked\n").expect("write untracked file");
    let workspace = repo.workspace();

    let outcome = commit(&workspace, &repo.root, "  snapshot changes  ")
        .await
        .expect("commit workspace");

    let head = repo.git(&["rev-parse", "HEAD"]);
    assert_eq!(outcome.commit_sha, head);
    assert_eq!(
        outcome.commit_sha.len(),
        40,
        "a full commit sha is returned"
    );
    assert_eq!(
        repo.git(&["log", "-1", "--format=%s"]),
        "snapshot changes",
        "the message is trimmed"
    );
    assert!(
        repo.git(&["status", "--porcelain"]).is_empty(),
        "every change is committed"
    );
    let files = repo.git(&["ls-tree", "--name-only", "HEAD"]);
    let files: Vec<&str> = files.lines().collect();
    assert!(files.contains(&"tracked.txt"));
    assert!(files.contains(&"new.txt"), "untracked files are staged");
}

#[tokio::test]
async fn commit_commits_inside_a_linked_worktree() {
    let repo = Repo::init();
    repo.commit("tracked.txt", "base\n", "base commit");
    let workspace = repo.workspace();
    let checkout = workspace
        .create_worktree(WorktreeRequest {
            project_id: "project-1".to_owned(),
            repository_root: repo.root.clone(),
            base_branch: Some("main".to_owned()),
            thread_id: "thread-1".to_owned(),
            workspace_id: "workspace-1".to_owned(),
        })
        .await
        .expect("create worktree");
    std::fs::write(checkout.worktree_path.join("new.txt"), "worktree change\n")
        .expect("write worktree file");

    let outcome = commit(&workspace, &checkout.worktree_path, "worktree snapshot")
        .await
        .expect("commit worktree");

    assert_eq!(
        outcome.commit_sha,
        repo.git_at(&checkout.worktree_path, &["rev-parse", "HEAD"])
    );
    assert_eq!(
        repo.git_at(&checkout.worktree_path, &["log", "-1", "--format=%s"]),
        "worktree snapshot"
    );
    assert!(
        repo.git_at(&checkout.worktree_path, &["status", "--porcelain"])
            .is_empty(),
        "the worktree is clean after commit"
    );
}

#[tokio::test]
async fn commit_rejects_an_empty_message() {
    let repo = Repo::init();
    let head = repo.commit("tracked.txt", "base\n", "base commit");
    std::fs::write(repo.root.join("tracked.txt"), "changed\n").expect("modify tracked file");
    let workspace = repo.workspace();

    let error = commit(&workspace, &repo.root, "   ")
        .await
        .expect_err("empty message must fail");

    assert_eq!(error.code, ErrorCode::ValidationFailed);
    assert_eq!(repo.git(&["rev-parse", "HEAD"]), head, "HEAD is unchanged");
    assert!(
        !repo.git(&["status", "--porcelain"]).is_empty(),
        "the working tree stays dirty"
    );
}

#[tokio::test]
async fn commit_rejects_a_clean_working_tree() {
    let repo = Repo::init();
    repo.commit("tracked.txt", "base\n", "base commit");
    let workspace = repo.workspace();

    let error = commit(&workspace, &repo.root, "nothing to commit")
        .await
        .expect_err("clean tree must fail");

    assert_eq!(error.code, ErrorCode::InvalidState);
}

#[tokio::test]
async fn push_creates_a_remote_branch_sets_upstream_and_is_repeatable() {
    let repo = Repo::init();
    repo.commit("tracked.txt", "base\n", "base commit");
    repo.git(&["checkout", "-q", "-b", "feature/topic"]);
    let head = repo.commit("topic.txt", "topic\n", "topic commit");
    let bare = repo.init_bare_origin();
    let workspace = repo.workspace();

    let first = push(&workspace, &repo.root).await.expect("first push");
    assert_eq!(first.branch, "feature/topic");
    assert_eq!(
        repo.git(&[
            "rev-parse",
            "--abbrev-ref",
            "--symbolic-full-name",
            "@{upstream}"
        ]),
        "origin/feature/topic"
    );
    assert_eq!(
        repo.git_at(&bare, &["rev-parse", "refs/heads/feature/topic"]),
        head,
        "the bare origin received the branch at HEAD"
    );

    let second = push(&workspace, &repo.root)
        .await
        .expect("second push with no new commits");
    assert_eq!(second.branch, "feature/topic");
}

#[tokio::test]
async fn push_without_origin_is_rejected() {
    let repo = Repo::init();
    repo.commit("tracked.txt", "base\n", "base commit");
    let workspace = repo.workspace();

    let error = push(&workspace, &repo.root)
        .await
        .expect_err("missing origin must fail");

    assert_eq!(error.code, ErrorCode::InvalidState);
}

#[tokio::test]
async fn push_on_detached_head_is_rejected() {
    let repo = Repo::init();
    repo.commit("tracked.txt", "base\n", "base commit");
    repo.init_bare_origin();
    repo.git(&["checkout", "-q", "--detach", "HEAD"]);
    let workspace = repo.workspace();

    let error = push(&workspace, &repo.root)
        .await
        .expect_err("detached head must fail");

    assert_eq!(error.code, ErrorCode::InvalidState);
}
