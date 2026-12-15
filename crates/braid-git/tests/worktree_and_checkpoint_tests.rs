//! Behavior tests for external worktree lifecycle and lossless checkpoints.
//! Traceability: REQ-001/REQ-002 -> AC-001/AC-002/AC-003/AC-004.
//! All state is driven through `GitWorkspacePort` against real temporary Git repositories.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

use braid_core::ports::{
    CheckpointDeletion, CheckpointRequest, CheckpointRestoreRequest, GitWorkspacePort, PortError,
    WorktreeCheckout, WorktreeFinishRequest, WorktreeMergeRequest, WorktreeReopenRequest,
    WorktreeRequest,
};
use braid_git::{GitWorkspace, GitWorkspaceConfig};
use braid_protocol::domain::CheckpointKind;
use braid_protocol::error::ErrorCode;

fn nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock after epoch")
        .as_nanos()
}

struct Repo {
    root: PathBuf,
    home: PathBuf,
}

impl Repo {
    fn init(tag: &str) -> Self {
        let base = std::env::temp_dir().join(format!(
            "braid-git-wt-{tag}-{}-{}",
            std::process::id(),
            nanos()
        ));
        let root = base.join("repo");
        let home = base.join("home");
        std::fs::create_dir_all(&root).expect("create repo dir");
        std::fs::create_dir_all(&home).expect("create isolated home");
        let repo = Self { root, home };
        repo.git(&["init", "-q", "-b", "main"]);
        repo.git(&["config", "commit.gpgsign", "false"]);
        repo
    }

    fn git_result_at(&self, dir: &Path, args: &[&str]) -> Output {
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
            .output()
            .expect("spawn git")
    }

    fn git_at(&self, dir: &Path, args: &[&str]) -> Output {
        let out = self.git_result_at(dir, args);
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        out
    }

    fn git(&self, args: &[&str]) -> Output {
        self.git_at(&self.root, args)
    }

    fn stdout_at(&self, dir: &Path, args: &[&str]) -> String {
        String::from_utf8(self.git_at(dir, args).stdout)
            .expect("utf8 git output")
            .trim()
            .to_owned()
    }

    fn stdout(&self, args: &[&str]) -> String {
        self.stdout_at(&self.root, args)
    }

    fn write_at(&self, dir: &Path, rel: &str, content: &str) -> PathBuf {
        let path = dir.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create parent dir");
        }
        std::fs::write(&path, content).expect("write file");
        path
    }

    fn write(&self, rel: &str, content: &str) -> PathBuf {
        self.write_at(&self.root, rel, content)
    }

    fn commit_at(&self, dir: &Path, message: &str) -> String {
        self.git_at(dir, &["add", "-A"]);
        self.git_at(dir, &["commit", "-q", "-m", message]);
        self.stdout_at(dir, &["rev-parse", "HEAD"])
    }

    fn commit(&self, message: &str) -> String {
        self.commit_at(&self.root, message)
    }

    fn is_clean(&self) -> bool {
        self.stdout(&["status", "--porcelain"]).is_empty()
    }
}

fn root_for(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "braid-git-roots-{tag}-{}-{}",
        std::process::id(),
        nanos()
    ));
    std::fs::create_dir_all(&dir).expect("create worktrees root");
    dir
}

fn index_bytes(repo: &Repo, dir: &Path) -> Vec<u8> {
    let relative = repo.stdout_at(dir, &["rev-parse", "--git-path", "index"]);
    let path = PathBuf::from(relative);
    let path = if path.is_absolute() {
        path
    } else {
        dir.join(path)
    };
    std::fs::read(&path).expect("read the real Git index")
}

fn git_workspace(root: &Path) -> GitWorkspace {
    GitWorkspace::new(GitWorkspaceConfig {
        worktrees_root: root.to_path_buf(),
        previous_worktrees_roots: Vec::new(),
    })
}

/// A deterministic thread id derived from the workspace id, so composed names stay stable.
fn thread_id_for(workspace_id: &str) -> String {
    let mut short: String = workspace_id
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(8)
        .flat_map(char::to_lowercase)
        .collect();
    while short.len() < 8 {
        short.push('0');
    }
    format!("{short}-0000-4000-8000-000000000000")
}

fn request(repo: &Repo, workspace_id: &str) -> WorktreeRequest {
    WorktreeRequest {
        project_id: format!("project-{workspace_id}"),
        repository_root: repo.root.clone(),
        base_branch: "main".to_owned(),
        thread_id: thread_id_for(workspace_id),
        workspace_id: workspace_id.to_owned(),
    }
}

async fn checkout(ws: &GitWorkspace, repo: &Repo, id: &str) -> WorktreeCheckout {
    ws.create_worktree(request(repo, id))
        .await
        .expect("create worktree")
}

fn assert_layout(repo: &Repo, root: &Path, wt: &WorktreeCheckout, workspace_id: &str) {
    let thread_id = thread_id_for(workspace_id);
    assert_eq!(
        wt.branch_name,
        format!("braid/thread-{thread_id}"),
        "branch is the braid namespace plus the full thread id"
    );
    assert!(
        repo.git_result_at(
            &repo.root,
            &["check-ref-format", "--branch", &wt.branch_name]
        )
        .status
        .success(),
        "branch is a valid Git ref"
    );

    let path = &wt.worktree_path;
    assert!(
        path.starts_with(root),
        "worktree lives under configured root"
    );
    assert_eq!(
        path.parent().and_then(Path::file_name),
        repo.root.file_name(),
        "second-level directory is the repo basename"
    );
    let expected_directory = wt.branch_name.replace('/', "-");
    let name = path.file_name().expect("worktree name").to_string_lossy();
    assert_eq!(
        name,
        expected_directory.as_str(),
        "directory name is the branch name with `/` replaced by `-`"
    );
}

fn assert_port_error<T: std::fmt::Debug>(result: Result<T, PortError>, expected: ErrorCode) {
    let err = result.unwrap_err();
    assert_eq!(err.code, expected, "unexpected message: {}", err.message);
}

fn checkpoint_request(wt: &Path, thread: &str, id: &str) -> CheckpointRequest {
    CheckpointRequest {
        project_id: format!("project-{}", thread),
        thread_id: thread.to_owned(),
        checkpoint_id: id.to_owned(),
        worktree_path: wt.to_path_buf(),
        kind: CheckpointKind::Turn,
        max_file_bytes: 10 * 1024 * 1024,
        max_untracked: 5000,
    }
}

#[tokio::test]
async fn worktree_is_external_named_and_leaves_main_clean() {
    let repo = Repo::init("layout");
    repo.write("f.txt", "base\n");
    repo.commit("base");
    let root = root_for("layout");
    let ws = git_workspace(&root);

    let wt = checkout(&ws, &repo, "ws-1").await;
    assert_layout(&repo, &root, &wt, "ws-1");
    assert!(
        wt.worktree_path.join("f.txt").exists(),
        "worktree has files"
    );
    assert!(repo.is_clean(), "main working tree stays clean");
}

#[tokio::test]
async fn same_basename_repositories_get_distinct_directories() {
    let first = Repo::init("same-a");
    let second = Repo::init("same-b");
    for repo in [&first, &second] {
        repo.write("f.txt", "base\n");
        repo.commit("base");
    }
    assert_eq!(first.root.file_name(), second.root.file_name());
    let root = root_for("same");
    let ws = git_workspace(&root);

    let a = checkout(&ws, &first, "ws-a").await;
    let b = checkout(&ws, &second, "ws-b").await;
    assert_layout(&first, &root, &a, "ws-a");
    assert_layout(&second, &root, &b, "ws-b");
    assert_ne!(a.worktree_path, b.worktree_path, "distinct absolute repos");
    assert_ne!(
        a.worktree_path.file_name(),
        b.worktree_path.file_name(),
        "equal repo basenames get distinct directories because their thread ids differ"
    );
}

#[tokio::test]
async fn directory_collision_appends_numeric_suffixes() {
    let repo = Repo::init("collision");
    repo.write("f.txt", "base\n");
    repo.commit("base");
    let root = root_for("collision");
    let ws = git_workspace(&root);
    let req = request(&repo, "ws-dup");

    let first = ws
        .create_worktree(req.clone())
        .await
        .expect("first worktree");
    let expected_directory = first.branch_name.replace('/', "-");
    assert_eq!(
        first
            .worktree_path
            .file_name()
            .expect("worktree name")
            .to_string_lossy(),
        expected_directory.as_str(),
        "an uncollided name is exactly the branch with `/` replaced by `-`"
    );
    let base = first.worktree_path.clone();
    ws.remove_worktree(&req.project_id, &base, false)
        .await
        .expect("remove first worktree");
    std::fs::create_dir_all(&base).expect("blocker at first path");

    let second = ws
        .create_worktree(req.clone())
        .await
        .expect("second worktree");
    assert_eq!(
        second.branch_name, first.branch_name,
        "a directory collision keeps the branch name stable"
    );
    assert!(second.worktree_path.to_string_lossy().ends_with("-2"));
    ws.remove_worktree(&req.project_id, &second.worktree_path, false)
        .await
        .expect("remove second worktree");
    std::fs::create_dir_all(&second.worktree_path).expect("blocker at second path");

    let third = ws.create_worktree(req).await.expect("third worktree");
    assert!(third.worktree_path.to_string_lossy().ends_with("-3"));
}

// AC-001: the branch and the directory embed the full thread id verbatim and map 1:1 onto each
// other, with no slug, digest or truncation in between.
#[tokio::test]
async fn branch_and_directory_embed_the_full_thread_id_verbatim() {
    let repo = Repo::init("full-id");
    repo.write("f.txt", "base\n");
    repo.commit("base");
    let root = root_for("full-id");
    let ws = git_workspace(&root);
    let thread_id = "01912a3b-4c5d-7e8f-9a0b-1c2d3e4f5a6b";
    let mut req = request(&repo, "ws-full-id");
    req.thread_id = thread_id.to_owned();

    let wt = ws.create_worktree(req).await.expect("create worktree");
    let expected_branch = format!("braid/thread-{thread_id}");
    assert_eq!(wt.branch_name, expected_branch);
    assert!(
        wt.branch_name.contains(thread_id),
        "branch embeds the full thread id"
    );
    assert!(
        repo.git_result_at(
            &repo.root,
            &["check-ref-format", "--branch", &wt.branch_name]
        )
        .status
        .success(),
        "the full thread id is a valid Git ref component"
    );

    let expected_directory = format!("braid-thread-{thread_id}");
    let name = wt
        .worktree_path
        .file_name()
        .expect("worktree name")
        .to_string_lossy();
    assert_eq!(name, expected_directory.as_str());
    assert!(
        name.contains(thread_id),
        "directory embeds the full thread id"
    );
    assert_eq!(
        name,
        wt.branch_name.replace('/', "-").as_str(),
        "directory is exactly the branch name with `/` replaced by `-`"
    );
}

// AC-002: worktrees created at the same instant keep distinct branches and directories because
// each of their names carries its own full thread id.
#[tokio::test]
async fn concurrent_untitled_worktrees_get_distinct_branches_and_directories() {
    let repo = Repo::init("untitled");
    repo.write("f.txt", "base\n");
    repo.commit("base");
    let root = root_for("untitled");
    let ws = git_workspace(&root);

    // Four UUIDv7-shaped ids minted in the same instant share their timestamp prefix; only the
    // full ids differ.
    let mut first = request(&repo, "ws-untitled-a");
    first.thread_id = "01912a3b-4c5d-7e8f-9a0b-1c2d3e4f5a6b".to_owned();
    let mut second = request(&repo, "ws-untitled-b");
    second.thread_id = "01912a3b-4c5d-7e81-9122-334455667788".to_owned();
    let mut third = request(&repo, "ws-untitled-c");
    third.thread_id = "01912a3b-4c5d-7e9a-bcde-fabcdefabcdefa".to_owned();
    let mut fourth = request(&repo, "ws-untitled-d");
    fourth.thread_id = "01912a3b-4c5d-7eaf-edcb-a9876543210f".to_owned();
    let ids = [
        first.thread_id.clone(),
        second.thread_id.clone(),
        third.thread_id.clone(),
        fourth.thread_id.clone(),
    ];
    for req in [&mut first, &mut second, &mut third, &mut fourth] {
        req.project_id = "project-untitled".to_owned();
    }

    let (a, b, c, d) = tokio::join!(
        ws.create_worktree(first),
        ws.create_worktree(second),
        ws.create_worktree(third),
        ws.create_worktree(fourth),
    );
    let checkouts = [
        a.expect("first"),
        b.expect("second"),
        c.expect("third"),
        d.expect("fourth"),
    ];
    let branches: Vec<&str> = checkouts
        .iter()
        .map(|checkout| checkout.branch_name.as_str())
        .collect();
    let unique_branches: std::collections::BTreeSet<&str> = branches.iter().copied().collect();
    assert_eq!(
        unique_branches.len(),
        4,
        "each worktree owns a distinct branch: {branches:?}"
    );

    for (checkout, thread_id) in checkouts.iter().zip(ids.iter()) {
        let expected_branch = format!("braid/thread-{thread_id}");
        assert_eq!(
            checkout.branch_name, expected_branch,
            "branch is the braid namespace plus the full thread id"
        );
        assert!(
            repo.git_result_at(
                &repo.root,
                &["check-ref-format", "--branch", &checkout.branch_name]
            )
            .status
            .success(),
            "branch is a valid Git ref"
        );
        let name = checkout
            .worktree_path
            .file_name()
            .expect("worktree name")
            .to_string_lossy();
        assert_eq!(
            name,
            format!("braid-thread-{thread_id}").as_str(),
            "directory is exactly the branch name with `/` replaced by `-`"
        );
    }
    let paths: std::collections::BTreeSet<&Path> = checkouts
        .iter()
        .map(|checkout| checkout.worktree_path.as_path())
        .collect();
    assert_eq!(paths.len(), 4, "managed directories must be distinct");
}

#[tokio::test]
async fn unsafe_worktrees_roots_fail_closed() {
    let repo = Repo::init("badroot");
    repo.write("f.txt", "base\n");
    repo.commit("base");
    for bad in [PathBuf::from("/"), PathBuf::from("relative/worktrees")] {
        let ws = GitWorkspace::new(GitWorkspaceConfig {
            worktrees_root: bad,
            previous_worktrees_roots: Vec::new(),
        });
        let result = ws.create_worktree(request(&repo, "ws-bad")).await;
        assert!(result.is_err(), "unsafe root must not create a worktree");
    }
    assert!(repo.is_clean(), "rejected roots leave the repo untouched");
}

// AC-001: both names embed the thread id verbatim, so an id that is not already a legal ref and
// path component is refused before Git is invoked.
#[tokio::test]
async fn invalid_thread_ids_are_rejected_before_any_change() {
    let repo = Repo::init("invalid-id");
    repo.write("f.txt", "base\n");
    repo.commit("base");
    let root = root_for("invalid-id");
    let ws = git_workspace(&root);

    for bad in [
        "../escape",
        "bad/id",
        "",
        "-leading",
        ".leading",
        "a..b",
        "trailing.",
        "name.lock",
    ] {
        let mut req = request(&repo, "ws-invalid");
        req.thread_id = bad.to_owned();
        assert_port_error(ws.create_worktree(req).await, ErrorCode::ValidationFailed);
    }
    assert!(repo.is_clean(), "rejected ids leave the repo untouched");
    assert_eq!(
        std::fs::read_dir(&root).expect("read root").count(),
        0,
        "no managed directory is created for a rejected id"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn symlink_escape_is_forbidden_and_link_target_survives_removal() {
    let repo = Repo::init("symlink");
    repo.write("f.txt", "base\n");
    repo.commit("base");
    let root = root_for("symlink");
    let ws = git_workspace(&root);
    let req = request(&repo, "ws-link");

    let wt = ws
        .create_worktree(req.clone())
        .await
        .expect("first worktree");
    let victim = root.join("victim");
    std::fs::create_dir_all(&victim).expect("create victim dir");
    let sentinel = victim.join("keep-me.txt");
    std::fs::write(&sentinel, "do not delete").expect("write sentinel");
    ws.remove_worktree(&req.project_id, &wt.worktree_path, false)
        .await
        .expect("remove clean worktree");
    std::os::unix::fs::symlink(&victim, &wt.worktree_path).expect("plant escaping symlink");

    assert_port_error(ws.create_worktree(req.clone()).await, ErrorCode::Forbidden);
    let _ = ws
        .remove_worktree(&req.project_id, &wt.worktree_path, true)
        .await;
    assert!(sentinel.exists(), "symlink target survives remove_worktree");
}

#[tokio::test]
async fn merge_rejects_a_dirty_source_worktree() {
    let repo = Repo::init("dirty-source");
    repo.write("f.txt", "base\n");
    repo.commit("base");
    let ws = git_workspace(&root_for("dirty-source"));
    let wt = checkout(&ws, &repo, "ws-dirty-src").await;
    repo.write_at(&wt.worktree_path, "f.txt", "uncommitted\n");

    assert_port_error(
        ws.merge_worktree(WorktreeMergeRequest {
            project_id: format!("project-{}", "ws-dirty-src"),
            worktree_path: wt.worktree_path.clone(),
            merge_target_branch: "main".to_owned(),
        })
        .await,
        ErrorCode::DirtyWorktree,
    );
}

#[tokio::test]
async fn merge_rejects_injection_and_missing_target_branches() {
    let repo = Repo::init("merge-validation");
    repo.write("f.txt", "base\n");
    repo.commit("base");
    let ws = git_workspace(&root_for("merge-validation"));
    let wt = checkout(&ws, &repo, "ws-valid").await;

    for target in ["", "-x", "a..b", "bad\nbranch"] {
        assert_port_error(
            ws.merge_worktree(WorktreeMergeRequest {
                project_id: "project-ws-valid".to_owned(),
                worktree_path: wt.worktree_path.clone(),
                merge_target_branch: target.to_owned(),
            })
            .await,
            ErrorCode::ValidationFailed,
        );
    }
    assert_port_error(
        ws.merge_worktree(WorktreeMergeRequest {
            project_id: "project-ws-valid".to_owned(),
            worktree_path: wt.worktree_path.clone(),
            merge_target_branch: "no-such-branch".to_owned(),
        })
        .await,
        ErrorCode::NotFound,
    );
}

#[tokio::test]
async fn merge_rejects_wrong_or_detached_main_checkout() {
    for detached in [false, true] {
        let tag = if detached { "detached" } else { "other-branch" };
        let repo = Repo::init(tag);
        repo.write("f.txt", "base\n");
        repo.commit("base");
        let ws = git_workspace(&root_for(tag));
        let wt = checkout(&ws, &repo, "ws-main-state").await;
        if detached {
            repo.git(&["checkout", "-q", "--detach"]);
        } else {
            repo.git(&["checkout", "-q", "-b", "side"]);
        }
        assert_port_error(
            ws.merge_worktree(WorktreeMergeRequest {
                project_id: "project-ws-main-state".to_owned(),
                worktree_path: wt.worktree_path.clone(),
                merge_target_branch: "main".to_owned(),
            })
            .await,
            ErrorCode::InvalidState,
        );
    }
}

#[tokio::test]
async fn merge_rejects_a_dirty_main_checkout() {
    let repo = Repo::init("dirty-main");
    repo.write("f.txt", "base\n");
    repo.commit("base");
    let ws = git_workspace(&root_for("dirty-main"));
    let wt = checkout(&ws, &repo, "ws-dirty-main").await;
    repo.write("f.txt", "dirty-main\n");

    assert_port_error(
        ws.merge_worktree(WorktreeMergeRequest {
            project_id: "project-ws-dirty-main".to_owned(),
            worktree_path: wt.worktree_path.clone(),
            merge_target_branch: "main".to_owned(),
        })
        .await,
        ErrorCode::DirtyWorktree,
    );
}

#[tokio::test]
async fn conflicting_merge_aborts_cleanly_without_touching_target() {
    let repo = Repo::init("conflict");
    repo.write("f.txt", "base\n");
    repo.commit("base");
    let ws = git_workspace(&root_for("conflict"));
    let wt = checkout(&ws, &repo, "ws-conflict").await;
    repo.write_at(&wt.worktree_path, "f.txt", "source\n");
    repo.commit_at(&wt.worktree_path, "source edit");
    repo.write("f.txt", "main\n");
    repo.commit("main edit");

    assert_port_error(
        ws.merge_worktree(WorktreeMergeRequest {
            project_id: "project-ws-conflict".to_owned(),
            worktree_path: wt.worktree_path.clone(),
            merge_target_branch: "main".to_owned(),
        })
        .await,
        ErrorCode::WorktreeConflict,
    );
    assert_eq!(
        std::fs::read_to_string(repo.root.join("f.txt")).expect("read target"),
        "main\n",
        "target content is unchanged"
    );
    assert!(
        !repo
            .git_result_at(&repo.root, &["rev-parse", "-q", "--verify", "MERGE_HEAD"])
            .status
            .success(),
        "no merge is left in progress"
    );
    assert!(repo.is_clean(), "main working tree is still clean");
}

#[tokio::test]
async fn successful_merge_returns_the_new_commit_sha() {
    let repo = Repo::init("merge-ok");
    repo.write("f.txt", "base\n");
    repo.commit("base");
    let ws = git_workspace(&root_for("merge-ok"));
    let wt = checkout(&ws, &repo, "ws-merge-ok").await;
    repo.write_at(&wt.worktree_path, "f.txt", "source\n");
    repo.commit_at(&wt.worktree_path, "source edit");

    let outcome = ws
        .merge_worktree(WorktreeMergeRequest {
            project_id: "project-ws-merge-ok".to_owned(),
            worktree_path: wt.worktree_path.clone(),
            merge_target_branch: "main".to_owned(),
        })
        .await
        .expect("merge succeeds");
    assert_eq!(outcome.merged_commit_sha.len(), 40, "returns a full sha");
    assert!(
        outcome
            .merged_commit_sha
            .chars()
            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
    );
    assert_eq!(
        std::fs::read_to_string(repo.root.join("f.txt")).expect("read target"),
        "source\n"
    );
}

#[tokio::test]
async fn finish_commits_a_dirty_tree_and_merges_it_into_the_target() {
    let repo = Repo::init("finish");
    repo.write("f.txt", "base\n");
    repo.commit("base");
    let ws = git_workspace(&root_for("finish"));
    let wt = checkout(&ws, &repo, "ws-finish").await;
    repo.write_at(&wt.worktree_path, "f.txt", "uncommitted\n");
    repo.write_at(&wt.worktree_path, "added.txt", "untracked\n");

    let outcome = ws
        .finish_worktree(WorktreeFinishRequest {
            project_id: "project-ws-finish".to_owned(),
            worktree_path: wt.worktree_path.clone(),
            merge_target_branch: "main".to_owned(),
            message: "braid: finish me".to_owned(),
        })
        .await
        .expect("finish succeeds");
    let commit_sha = outcome.commit_sha.expect("dirty tree gets a commit");
    assert_eq!(commit_sha.len(), 40, "returns a full source sha");
    assert_eq!(
        repo.stdout_at(&wt.worktree_path, &["log", "-1", "--pretty=%s"]),
        "braid: finish me",
        "the commit carries the generated subject"
    );
    assert_eq!(
        repo.stdout_at(&wt.worktree_path, &["status", "--porcelain"]),
        "",
        "finishing leaves the checkout clean"
    );
    assert_eq!(
        std::fs::read_to_string(repo.root.join("f.txt")).expect("read target"),
        "uncommitted\n",
        "the merge carries working-tree edits"
    );
    assert_eq!(
        std::fs::read_to_string(repo.root.join("added.txt")).expect("read target"),
        "untracked\n",
        "the merge carries untracked files"
    );
}

#[tokio::test]
async fn finish_skips_the_commit_for_a_clean_tree() {
    let repo = Repo::init("finish-clean");
    repo.write("f.txt", "base\n");
    repo.commit("base");
    let ws = git_workspace(&root_for("finish-clean"));
    let wt = checkout(&ws, &repo, "ws-finish-clean").await;

    let outcome = ws
        .finish_worktree(WorktreeFinishRequest {
            project_id: "project-ws-finish-clean".to_owned(),
            worktree_path: wt.worktree_path.clone(),
            merge_target_branch: "main".to_owned(),
            message: "braid: clean".to_owned(),
        })
        .await
        .expect("finish succeeds");
    assert_eq!(outcome.commit_sha, None);
    assert_eq!(outcome.merged_commit_sha.len(), 40);
}

#[tokio::test]
async fn finish_keeps_the_commit_when_the_merge_conflicts() {
    let repo = Repo::init("finish-conflict");
    repo.write("f.txt", "base\n");
    repo.commit("base");
    let ws = git_workspace(&root_for("finish-conflict"));
    let wt = checkout(&ws, &repo, "ws-finish-conflict").await;
    repo.write_at(&wt.worktree_path, "f.txt", "source\n");
    repo.commit_at(&wt.worktree_path, "source edit");
    repo.write_at(&wt.worktree_path, "f.txt", "source uncommitted\n");

    repo.write("f.txt", "main\n");
    repo.commit("main edit");

    let error = ws
        .finish_worktree(WorktreeFinishRequest {
            project_id: "project-ws-finish-conflict".to_owned(),
            worktree_path: wt.worktree_path.clone(),
            merge_target_branch: "main".to_owned(),
            message: "braid: conflict".to_owned(),
        })
        .await
        .expect_err("conflict is reported");
    assert_eq!(error.code, ErrorCode::WorktreeConflict);
    assert_eq!(
        repo.stdout_at(&wt.worktree_path, &["log", "-1", "--pretty=%s"]),
        "braid: conflict",
        "the source commit survives the failed merge"
    );
    assert!(
        wt.worktree_path.exists(),
        "the caller still owns a usable checkout"
    );
    assert_eq!(
        std::fs::read_to_string(repo.root.join("f.txt")).expect("read target"),
        "main\n",
        "the target keeps its own side"
    );
}

#[tokio::test]
async fn forced_removal_drops_the_directory_but_keeps_the_branch() {
    let repo = Repo::init("remove");
    repo.write("f.txt", "base\n");
    repo.commit("base");
    let root = root_for("remove");
    let ws = git_workspace(&root);
    let wt = checkout(&ws, &repo, "ws-remove").await;
    repo.write_at(&wt.worktree_path, "f.txt", "dirty\n");

    let id = "project-ws-remove";
    assert_port_error(
        ws.remove_worktree(id, &wt.worktree_path, false).await,
        ErrorCode::DirtyWorktree,
    );
    ws.remove_worktree(id, &wt.worktree_path, true)
        .await
        .expect("forced removal succeeds");
    assert!(!wt.worktree_path.exists(), "directory is removed");
    assert!(
        repo.git_result_at(
            &repo.root,
            &[
                "show-ref",
                "--verify",
                &format!("refs/heads/{}", wt.branch_name)
            ]
        )
        .status
        .success(),
        "branch remains usable"
    );
}

#[tokio::test]
async fn checkpoint_leaves_the_real_index_and_temporary_index_intact() {
    let repo = Repo::init("checkpoint");
    repo.write("f.txt", "base\n");
    repo.commit("base");
    let ws = git_workspace(&root_for("checkpoint"));
    let wt = checkout(&ws, &repo, "ws-cp").await;
    repo.write_at(&wt.worktree_path, "f.txt", "staged\n");
    repo.git_at(&wt.worktree_path, &["add", "f.txt"]);
    repo.write_at(&wt.worktree_path, "loose.txt", "untracked\n");
    let before = repo.stdout_at(&wt.worktree_path, &["diff", "--cached", "--name-only"]);

    let snapshot = ws
        .create_checkpoint(checkpoint_request(&wt.worktree_path, "thread-1", "cp-1"))
        .await
        .expect("checkpoint succeeds");
    assert_eq!(
        snapshot.git_ref, "refs/braid/checkpoints/thread-1/cp-1",
        "ref is namespaced"
    );
    assert!(
        repo.git_result_at(&repo.root, &["show-ref", "--verify", &snapshot.git_ref])
            .status
            .success(),
        "snapshot ref exists in the shared repository"
    );
    assert_eq!(
        snapshot.commit_sha.len(),
        40,
        "snapshot resolves to a commit"
    );
    assert_eq!(
        repo.stdout_at(&wt.worktree_path, &["diff", "--cached", "--name-only"]),
        before,
        "real index still shows the user's staged entries"
    );
    assert!(
        !wt.worktree_path.join("tmp_idx").exists(),
        "no stray temp index"
    );
    let git_dir = PathBuf::from(repo.stdout_at(&wt.worktree_path, &["rev-parse", "--git-dir"]));
    let git_dir = if git_dir.is_absolute() {
        git_dir
    } else {
        wt.worktree_path.join(git_dir)
    };
    assert!(
        !git_dir.join("tmp_idx").exists(),
        "git-dir temp index removed"
    );
}

#[tokio::test]
async fn checkpoint_captures_files_on_an_unborn_head() {
    let repo = Repo::init("unborn");
    repo.write("a.txt", "working file\n");
    repo.git(&["add", "a.txt"]);
    assert!(
        !repo
            .git_result_at(&repo.root, &["rev-parse", "--verify", "HEAD"])
            .status
            .success(),
        "repo starts unborn"
    );
    let ws = git_workspace(&root_for("unborn"));

    let snapshot = ws
        .create_checkpoint(checkpoint_request(&repo.root, "thread-u", "cp-u"))
        .await
        .expect("unborn checkpoint succeeds");
    let tree = repo.stdout(&["ls-tree", "-r", "--name-only", &snapshot.commit_sha]);
    assert!(
        tree.lines().any(|p| p == "a.txt"),
        "working file is captured"
    );
    assert_eq!(
        repo.stdout(&["show", &format!("{}:a.txt", snapshot.commit_sha)]),
        "working file"
    );
}

#[tokio::test]
async fn circuit_breakers_skip_oversized_excess_and_nested_git_paths() {
    let repo = Repo::init("breakers");
    repo.write("f.txt", "base\n");
    repo.commit("base");
    let ws = git_workspace(&root_for("breakers"));
    let wt = checkout(&ws, &repo, "ws-breakers").await;
    let dir = &wt.worktree_path;
    repo.write_at(dir, "big.bin", &"x".repeat(65));
    for n in 1..=3 {
        repo.write_at(dir, &format!("extra-{n}.txt"), "extra\n");
    }
    repo.write_at(dir, "vendor/nested/.git/config", "[core]\n");

    let mut req = checkpoint_request(dir, "thread-b", "cp-b");
    req.max_file_bytes = 64;
    req.max_untracked = 2;
    let snapshot = ws
        .create_checkpoint(req)
        .await
        .expect("checkpoint succeeds");

    assert!(
        snapshot
            .skipped_files
            .iter()
            .any(|p| p.ends_with("big.bin")),
        "oversized file is skipped"
    );
    assert!(
        snapshot
            .skipped_files
            .iter()
            .any(|p| p.ends_with("extra-3.txt") || p.ends_with("extra-2.txt")),
        "excess untracked files are skipped"
    );
    assert!(
        snapshot
            .skipped_files
            .iter()
            .any(|p| p.split('/').any(|part| part == ".git")),
        "nested .git is skipped"
    );
    let tree = repo.stdout_at(dir, &["ls-tree", "-r", "--name-only", &snapshot.commit_sha]);
    let tree_files: Vec<&str> = tree.lines().collect();
    assert!(
        !tree_files.iter().any(|p| p.ends_with("big.bin")),
        "excluded from snapshot"
    );
    assert!(
        !tree_files.iter().any(|p| p.starts_with("extra-")),
        "excess excluded"
    );
    assert!(
        !tree_files.iter().any(|p| p.contains("/.git/")),
        "nested git excluded"
    );
}

#[tokio::test]
async fn concurrent_checkpoint_and_merge_leave_no_index_lock() {
    let repo = Repo::init("concurrent");
    repo.write("f.txt", "base\n");
    repo.commit("base");
    let ws = git_workspace(&root_for("concurrent"));
    let cp_wt = checkout(&ws, &repo, "ws-cp-concurrent").await;
    let merge_wt = checkout(&ws, &repo, "ws-merge-concurrent").await;
    repo.write_at(&cp_wt.worktree_path, "f.txt", "staged\n");
    repo.git_at(&cp_wt.worktree_path, &["add", "f.txt"]);
    repo.write_at(&merge_wt.worktree_path, "f.txt", "merged\n");
    repo.commit_at(&merge_wt.worktree_path, "merge candidate");

    let cp_req = checkpoint_request(&cp_wt.worktree_path, "thread-c", "cp-c");
    let merge_req = WorktreeMergeRequest {
        project_id: "project-ws-merge-concurrent".to_owned(),
        worktree_path: merge_wt.worktree_path.clone(),
        merge_target_branch: "main".to_owned(),
    };
    let (cp, merge) = tokio::join!(ws.create_checkpoint(cp_req), ws.merge_worktree(merge_req));
    assert!(cp.is_ok(), "checkpoint completed without lock failure");
    assert!(merge.is_ok(), "merge completed without lock failure");

    let mut locks = vec![repo.root.join(".git/index.lock")];
    for wt in [&cp_wt.worktree_path, &merge_wt.worktree_path] {
        let rel = PathBuf::from(repo.stdout_at(wt, &["rev-parse", "--git-path", "index.lock"]));
        locks.push(if rel.is_absolute() { rel } else { wt.join(rel) });
    }
    for lock in locks {
        assert!(!lock.exists(), "no index.lock survives: {}", lock.display());
    }
}

#[tokio::test]
async fn delete_checkpoint_removes_the_snapshot_ref() {
    let repo = Repo::init("delete-cp");
    repo.write("f.txt", "base\n");
    repo.commit("base");
    let root = root_for("delete-cp");
    let ws = git_workspace(&root);
    let wt = checkout(&ws, &repo, "ws-delete-cp").await;
    let snapshot = ws
        .create_checkpoint(checkpoint_request(&wt.worktree_path, "thread-d", "cp-d"))
        .await
        .expect("checkpoint succeeds");
    assert!(
        repo.git_result_at(&repo.root, &["show-ref", "--verify", &snapshot.git_ref])
            .status
            .success(),
        "ref exists before deletion"
    );
    // A new instance has no in-memory repository map, as after a host restart.
    let restarted = git_workspace(&root);
    restarted
        .delete_checkpoint(CheckpointDeletion {
            project_id: "project-thread-d".to_owned(),
            git_ref: snapshot.git_ref.clone(),
            repository_root: repo.root.clone(),
        })
        .await
        .expect("a fresh instance deletes the checkpoint ref through repository_root");
    assert!(
        !repo
            .git_result_at(&repo.root, &["show-ref", "--verify", &snapshot.git_ref])
            .status
            .success(),
        "snapshot ref is gone"
    );
}

// AC-003: with no affected skipped paths restore needs no confirmation, aligns files through a
// temporary index and leaves the real index plus statically protected paths untouched.
#[tokio::test]
async fn restore_without_affected_skipped_files_is_index_clean_and_preserves_protected_paths() {
    let repo = Repo::init("restore-clean");
    repo.write("f.txt", "turn-one\n");
    repo.write("captured.txt", "captured-turn-one\n");
    repo.write(".gitignore", "ignored.log\n");
    repo.commit("turn one");
    let ws = git_workspace(&root_for("restore-clean"));
    let wt = checkout(&ws, &repo, "ws-restore-clean").await;
    let dir = &wt.worktree_path;
    repo.write_at(dir, "ignored.log", "ignored baseline\n");
    repo.write_at(dir, "vendor/nested/.git/config", "[core]\n");
    repo.write_at(dir, "target/artifact.bin", "build baseline\n");

    let snapshot = ws
        .create_checkpoint(checkpoint_request(dir, "thread-restore-clean", "cp-clean"))
        .await
        .expect("turn one checkpoint");
    assert_eq!(
        snapshot.commit_sha.len(),
        40,
        "the checkpoint resolves to a commit"
    );

    repo.write_at(dir, "f.txt", "staged-change\n");
    repo.git_at(dir, &["add", "f.txt"]);
    repo.write_at(dir, "added/regular.txt", "added regular\n");
    repo.git_at(dir, &["add", "added/regular.txt"]);
    repo.write_at(dir, "added/untracked.txt", "added untracked\n");
    repo.write_at(dir, "scratch/deep/extra.txt", "scratch\n");
    repo.write_at(dir, "captured.txt", "edited after turn one\n");
    repo.write_at(dir, "ignored.log", "ignored after turn one\n");
    repo.write_at(dir, "vendor/nested/.git/config", "[core]\nafter\n");
    repo.write_at(dir, "target/artifact.bin", "build after\n");
    let index_before = index_bytes(&repo, dir);

    let outcome = ws
        .restore_checkpoint(CheckpointRestoreRequest {
            project_id: "project-ws-restore-clean".to_owned(),
            worktree_path: dir.clone(),
            commit_sha: snapshot.commit_sha.clone(),
            confirm_skipped_files: false,
            skipped_files: Vec::new(),
            max_file_bytes: 1024,
        })
        .await
        .expect("restore without affected skipped files");
    assert!(
        !outcome.requires_confirmation,
        "no affected skipped paths means no confirmation"
    );
    assert!(
        outcome.affected_skipped_files.is_empty(),
        "no skipped path can be affected: {:?}",
        outcome.affected_skipped_files
    );

    for (relative, expected) in [
        ("f.txt", "turn-one\n"),
        ("captured.txt", "captured-turn-one\n"),
        ("ignored.log", "ignored after turn one\n"),
        ("vendor/nested/.git/config", "[core]\nafter\n"),
        ("target/artifact.bin", "build after\n"),
    ] {
        assert_eq!(
            std::fs::read_to_string(dir.join(relative)).expect("read restored file"),
            expected,
            "{relative} has the expected content"
        );
    }
    for relative in ["added/regular.txt", "added/untracked.txt", "scratch"] {
        assert!(
            !dir.join(relative).exists(),
            "{relative} is absent from turn one and must be removed"
        );
    }
    assert_eq!(
        index_bytes(&repo, dir),
        index_before,
        "real .git/index is unchanged"
    );
    let base_request = CheckpointRestoreRequest {
        project_id: "project-ws-restore-clean".to_owned(),
        worktree_path: dir.clone(),
        commit_sha: snapshot.commit_sha.clone(),
        confirm_skipped_files: false,
        skipped_files: Vec::new(),
        max_file_bytes: 1024,
    };
    assert_port_error(
        ws.restore_checkpoint(CheckpointRestoreRequest {
            commit_sha: "absent".to_owned(),
            ..base_request
        })
        .await,
        ErrorCode::NotFound,
    );
}

// AC-003: recorded oversized paths require explicit confirmation; uncaptured ones survive a
// confirmed restore while a captured path is restored and ordinary added files are removed.
#[tokio::test]
async fn restore_confirmation_excludes_protected_paths_and_preserves_uncaptured_skipped_files() {
    let repo = Repo::init("restore-confirm");
    repo.write("f.txt", "turn-one\n");
    repo.write("growing.txt", "small\n");
    repo.write(".gitignore", "ignored.log\n");
    repo.commit("turn one");
    let ws = git_workspace(&root_for("restore-confirm"));
    let wt = checkout(&ws, &repo, "ws-restore-confirm").await;
    let dir = &wt.worktree_path;
    repo.write_at(dir, "ignored.log", "ignored baseline\n");
    repo.write_at(dir, "vendor/nested/.git/config", "[core]\n");
    repo.write_at(dir, "target/artifact.bin", "build baseline\n");

    let snapshot = ws
        .create_checkpoint(checkpoint_request(
            dir,
            "thread-restore-confirm",
            "cp-confirm",
        ))
        .await
        .expect("turn one checkpoint");

    let oversized = "x".repeat(64);
    repo.write_at(dir, "oversized-new.bin", &oversized);
    repo.write_at(dir, "growing.txt", &oversized);
    repo.write_at(dir, "f.txt", "working-edit\n");
    repo.write_at(dir, "added/regular.txt", "regular after turn one\n");
    repo.git_at(dir, &["add", "added/regular.txt"]);
    repo.write_at(dir, "added/untracked.txt", "untracked after turn one\n");
    repo.write_at(dir, "ignored.log", "ignored after turn one\n");
    repo.write_at(dir, "vendor/nested/.git/config", "[core]\nafter\n");
    repo.write_at(dir, "target/artifact.bin", "build after\n");
    let index_before = index_bytes(&repo, dir);
    let skipped_files = vec![
        "oversized-new.bin".to_owned(),
        "growing.txt".to_owned(),
        "ignored.log".to_owned(),
        "target/artifact.bin".to_owned(),
        "vendor/nested/.git/config".to_owned(),
    ];
    let request = |confirm: bool| CheckpointRestoreRequest {
        project_id: "project-ws-restore-confirm".to_owned(),
        worktree_path: dir.clone(),
        commit_sha: snapshot.commit_sha.clone(),
        confirm_skipped_files: confirm,
        skipped_files: skipped_files.clone(),
        max_file_bytes: 32,
    };

    let unconfirmed = ws
        .restore_checkpoint(request(false))
        .await
        .expect("preflight succeeds");
    assert!(
        unconfirmed.requires_confirmation,
        "affected oversized paths must require confirmation"
    );
    assert_eq!(
        unconfirmed.affected_skipped_files,
        vec!["growing.txt".to_owned(), "oversized-new.bin".to_owned()],
        "only real affected paths are listed, sorted, without protected paths"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("f.txt")).expect("sentinel"),
        "working-edit\n",
        "nothing is written before confirmation"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("growing.txt")).expect("oversized captured file"),
        oversized
    );
    assert_eq!(
        index_bytes(&repo, dir),
        index_before,
        "real index is untouched before confirmation"
    );

    let confirmed = ws
        .restore_checkpoint(request(true))
        .await
        .expect("confirmed restore succeeds");
    assert!(!confirmed.requires_confirmation);
    assert_eq!(
        confirmed.affected_skipped_files,
        unconfirmed.affected_skipped_files
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("growing.txt")).expect("restored captured file"),
        "small\n",
        "a captured path that later grew is restored from the target tree"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("oversized-new.bin")).expect("uncaptured skipped file"),
        oversized,
        "an uncaptured skipped path is never deleted or rewritten"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("f.txt")).expect("restored tracked file"),
        "turn-one\n"
    );
    assert!(
        !dir.join("added").exists(),
        "ordinary added files and their directory are pruned"
    );
    for (relative, expected) in [
        ("ignored.log", "ignored after turn one\n"),
        ("vendor/nested/.git/config", "[core]\nafter\n"),
        ("target/artifact.bin", "build after\n"),
    ] {
        assert_eq!(
            std::fs::read_to_string(dir.join(relative)).expect("protected path"),
            expected,
            "{relative} is statically protected"
        );
    }
    assert_eq!(
        index_bytes(&repo, dir),
        index_before,
        "real .git/index is never written"
    );
}

// REQ-002 / AC-004: build output directories are skipped even when they are not gitignored.
#[tokio::test]
async fn checkpoint_skips_unignored_build_directories_under_the_untracked_cap() {
    let repo = Repo::init("skip-dirs");
    repo.write("f.txt", "base\n");
    repo.commit("base");
    let ws = git_workspace(&root_for("skip-dirs"));
    let wt = checkout(&ws, &repo, "ws-skip-dirs").await;
    let dir = &wt.worktree_path;
    repo.write_at(dir, "target/debug/out.bin", "build output\n");
    repo.write_at(dir, "node_modules/pkg/index.js", "module\n");
    repo.write_at(dir, "keep.txt", "keep\n");

    let snapshot = ws
        .create_checkpoint(checkpoint_request(dir, "thread-skip-dirs", "cp-skip-dirs"))
        .await
        .expect("checkpoint succeeds");
    for path in ["target/debug/out.bin", "node_modules/pkg/index.js"] {
        assert!(
            snapshot.skipped_files.iter().any(|p| p.ends_with(path)),
            "{path} must be recorded as skipped: {:?}",
            snapshot.skipped_files
        );
    }
    let tree = repo.stdout_at(dir, &["ls-tree", "-r", "--name-only", &snapshot.commit_sha]);
    let files: Vec<&str> = tree.lines().collect();
    assert!(
        files.contains(&"keep.txt"),
        "an ordinary untracked file stays in the snapshot"
    );
    assert!(
        !files.iter().any(|path| path
            .split('/')
            .any(|part| part == "target" || part == "node_modules")),
        "build directories are absent from the snapshot: {files:?}"
    );
}

// REQ-001 / AC-002: an unforced removal needs a clean tree and never deletes the branch.
#[tokio::test]
async fn clean_removal_succeeds_without_force_and_dirty_removal_is_refused() {
    let repo = Repo::init("remove-contract");
    repo.write("f.txt", "base\n");
    repo.commit("base");
    let ws = git_workspace(&root_for("remove-contract"));
    let clean = checkout(&ws, &repo, "ws-clean-remove").await;
    let id = "project-ws-clean-remove";
    ws.remove_worktree(id, &clean.worktree_path, false)
        .await
        .expect("a clean worktree is removable without force");
    assert!(!clean.worktree_path.exists(), "the directory is removed");
    assert!(
        repo.git_result_at(
            &repo.root,
            &[
                "show-ref",
                "--verify",
                &format!("refs/heads/{}", clean.branch_name)
            ]
        )
        .status
        .success(),
        "removal leaves the branch usable"
    );

    let dirty = checkout(&ws, &repo, "ws-dirty-remove").await;
    repo.write_at(&dirty.worktree_path, "f.txt", "dirty\n");
    assert_port_error(
        ws.remove_worktree("project-ws-dirty-remove", &dirty.worktree_path, false)
            .await,
        ErrorCode::DirtyWorktree,
    );
    assert!(
        dirty.worktree_path.exists(),
        "a refused removal keeps the tree"
    );
    assert_eq!(
        std::fs::read_to_string(dirty.worktree_path.join("f.txt")).expect("read dirty file"),
        "dirty\n"
    );
}

// REQ-001 / AC-002: Braid owns a managed checkout for the life of its workspace, so it locks the
// tree: an external cleanup cannot remove it, and only Braid's own removal releases the lock.
#[tokio::test]
async fn managed_checkout_is_locked_against_external_removal() {
    let repo = Repo::init("lock-contract");
    repo.write("f.txt", "base\n");
    repo.commit("base");
    let ws = git_workspace(&root_for("lock-contract"));
    let wt = checkout(&ws, &repo, "ws-locked").await;
    let path = wt
        .worktree_path
        .to_str()
        .expect("worktree path is valid utf-8");

    let listing = repo.stdout(&["worktree", "list", "--porcelain"]);
    assert!(
        listing.contains("locked braid workspace ws-locked"),
        "the checkout is locked under the workspace that owns it: {listing}"
    );

    let plain = repo.git_result_at(&repo.root, &["worktree", "remove", path]);
    assert!(
        !plain.status.success(),
        "an external removal of a running workspace is refused"
    );
    let forced = repo.git_result_at(&repo.root, &["worktree", "remove", "--force", path]);
    assert!(
        !forced.status.success(),
        "even --force is refused while the checkout stays locked"
    );
    assert!(wt.worktree_path.exists(), "both refusals keep the tree");

    ws.remove_worktree("project-ws-locked", &wt.worktree_path, false)
        .await
        .expect("Braid releases its own lock and removes the checkout");
    assert!(!wt.worktree_path.exists(), "the directory is removed");
    assert!(
        repo.stdout(&["worktree", "list", "--porcelain"])
            .matches("braid workspace ws-locked")
            .count()
            == 0,
        "the removed checkout leaves no registration behind"
    );
}

// REQ-001 / AC-002: the startup pass restores a lock an operator released and repeating it is a
// no-op, so a host can run it on every start without inspecting the checkout first.
#[tokio::test]
async fn ensure_worktree_locked_restores_and_tolerates_an_existing_lock() {
    let repo = Repo::init("lock-idempotent");
    repo.write("f.txt", "base\n");
    repo.commit("base");
    let ws = git_workspace(&root_for("lock-idempotent"));
    let wt = checkout(&ws, &repo, "ws-relock").await;
    let path = wt
        .worktree_path
        .to_str()
        .expect("worktree path is valid utf-8");
    let reason = braid_core::ports::worktree_lock_reason("ws-relock");

    assert!(
        lock_listed(&repo, "ws-relock"),
        "creation already locked the checkout"
    );
    ws.ensure_worktree_locked("project-ws-relock", &wt.worktree_path, &reason)
        .await
        .expect("an existing lock is not an error");

    repo.git(&["worktree", "unlock", path]);
    assert!(
        !lock_listed(&repo, "ws-relock"),
        "the fixture released the lock"
    );
    ws.ensure_worktree_locked("project-ws-relock", &wt.worktree_path, &reason)
        .await
        .expect("a released lock is restored");
    assert!(
        lock_listed(&repo, "ws-relock"),
        "the startup pass locks the checkout again"
    );
}

/// Whether `git worktree list` reports the lock Braid writes for one workspace.
fn lock_listed(repo: &Repo, workspace_id: &str) -> bool {
    repo.stdout(&["worktree", "list", "--porcelain"])
        .contains(&format!("locked braid workspace {workspace_id}"))
}

#[test]
fn init_repository_uses_the_requested_branch_and_is_safe_on_an_existing_repo() {
    let base = root_for("init-repository");
    let root = base.join("repo");
    let home = base.join("home");
    std::fs::create_dir_all(&root).expect("create repository directory");
    std::fs::create_dir_all(&home).expect("create isolated git home");

    braid_git::init_repository(&root, "develop").expect("new repository initializes");
    let repo = Repo {
        root: root.clone(),
        home,
    };
    assert!(
        root.join(".git").is_dir(),
        "a real Git repository is created"
    );
    assert_eq!(
        repo.stdout(&["symbolic-ref", "--short", "HEAD"]),
        "develop",
        "HEAD starts on the requested default branch"
    );

    std::fs::write(root.join("keep.txt"), "do not lose this\n").expect("write sentinel");
    braid_git::init_repository(&root, "develop").expect("re-initializing stays successful");
    assert_eq!(
        std::fs::read_to_string(root.join("keep.txt")).expect("read sentinel"),
        "do not lose this\n",
        "a second call must not corrupt the existing repository"
    );
    assert_eq!(
        repo.stdout(&["symbolic-ref", "--short", "HEAD"]),
        "develop",
        "the existing repository keeps its branch"
    );
}

fn reopen_request(repo: &Repo, wt: &WorktreeCheckout, workspace_id: &str) -> WorktreeReopenRequest {
    WorktreeReopenRequest {
        project_id: format!("project-{workspace_id}"),
        workspace_id: workspace_id.to_owned(),
        repository_root: repo.root.clone(),
        worktree_path: wt.worktree_path.clone(),
        branch_name: wt.branch_name.clone(),
        base_branch: Some("main".to_owned()),
    }
}

#[tokio::test]
async fn reopen_restores_the_recorded_branch_and_keeps_its_commits() {
    let repo = Repo::init("reopen-branch");
    repo.write("f.txt", "base\n");
    repo.commit("base");
    let ws = git_workspace(&root_for("reopen-branch"));
    let wt = checkout(&ws, &repo, "ws-reopen-branch").await;
    repo.write_at(&wt.worktree_path, "f.txt", "branch work\n");
    let head = repo.commit_at(&wt.worktree_path, "branch work");

    ws.remove_worktree("project-ws-reopen-branch", &wt.worktree_path, false)
        .await
        .expect("remove the checkout");
    assert!(!wt.worktree_path.exists(), "the clean removed the checkout");

    let reopened = ws
        .reopen_worktree(reopen_request(&repo, &wt, "ws-reopen-branch"))
        .await
        .expect("reopen succeeds");
    assert!(reopened.created, "the checkout had to be created again");
    assert!(
        !reopened.branch_recreated,
        "the recorded branch still existed"
    );
    assert_eq!(
        repo.stdout_at(&wt.worktree_path, &["rev-parse", "HEAD"]),
        head,
        "reopen never resets the branch to the base"
    );
    assert!(
        repo.stdout(&["worktree", "list", "--porcelain"])
            .contains("locked"),
        "the restored checkout is locked again"
    );
}

#[tokio::test]
async fn reopen_recreates_a_missing_branch_from_the_base() {
    let repo = Repo::init("reopen-missing-branch");
    repo.write("f.txt", "base\n");
    let base = repo.commit("base");
    let ws = git_workspace(&root_for("reopen-missing-branch"));
    let wt = checkout(&ws, &repo, "ws-reopen-missing").await;
    repo.write_at(&wt.worktree_path, "f.txt", "branch work\n");
    repo.commit_at(&wt.worktree_path, "branch work");
    ws.remove_worktree("project-ws-reopen-missing", &wt.worktree_path, false)
        .await
        .expect("remove the checkout");
    repo.git(&["branch", "-D", &wt.branch_name]);

    let reopened = ws
        .reopen_worktree(reopen_request(&repo, &wt, "ws-reopen-missing"))
        .await
        .expect("reopen recreates the branch");
    assert!(reopened.created);
    assert!(
        reopened.branch_recreated,
        "a deleted branch is reported as recreated"
    );
    assert_eq!(
        repo.stdout_at(&wt.worktree_path, &["rev-parse", "HEAD"]),
        base,
        "a recreated branch starts at the recorded base"
    );
}

#[tokio::test]
async fn reopen_refuses_a_foreign_directory_without_deleting_it() {
    let repo = Repo::init("reopen-occupied");
    repo.write("f.txt", "base\n");
    repo.commit("base");
    let ws = git_workspace(&root_for("reopen-occupied"));
    let wt = checkout(&ws, &repo, "ws-reopen-occupied").await;
    ws.remove_worktree("project-ws-reopen-occupied", &wt.worktree_path, false)
        .await
        .expect("remove the checkout");
    repo.write_at(&wt.worktree_path, "left.txt", "operator file\n");

    let error = ws
        .reopen_worktree(reopen_request(&repo, &wt, "ws-reopen-occupied"))
        .await
        .expect_err("an occupied path is refused");
    assert_eq!(error.code, ErrorCode::WorktreeConflict);
    assert_eq!(
        std::fs::read_to_string(wt.worktree_path.join("left.txt")).expect("operator file survives"),
        "operator file\n",
        "reopen never deletes foreign files"
    );
}

#[tokio::test]
async fn reopen_adopts_an_existing_valid_checkout_idempotently() {
    let repo = Repo::init("reopen-adopt");
    repo.write("f.txt", "base\n");
    repo.commit("base");
    let ws = git_workspace(&root_for("reopen-adopt"));
    let wt = checkout(&ws, &repo, "ws-reopen-adopt").await;
    repo.write_at(&wt.worktree_path, "f.txt", "branch work\n");
    let head = repo.commit_at(&wt.worktree_path, "branch work");

    let adopted = ws
        .reopen_worktree(reopen_request(&repo, &wt, "ws-reopen-adopt"))
        .await
        .expect("an existing checkout is adopted");
    assert!(!adopted.created, "no second checkout is created");
    assert!(!adopted.branch_recreated);
    assert_eq!(
        repo.stdout_at(&wt.worktree_path, &["rev-parse", "HEAD"]),
        head
    );
}

#[tokio::test]
async fn reopen_refuses_a_branch_checked_out_in_another_worktree() {
    let repo = Repo::init("reopen-held");
    repo.write("f.txt", "base\n");
    repo.commit("base");
    let ws = git_workspace(&root_for("reopen-held"));
    let wt = checkout(&ws, &repo, "ws-reopen-held").await;
    repo.write_at(&wt.worktree_path, "f.txt", "branch work\n");
    repo.commit_at(&wt.worktree_path, "branch work");
    ws.remove_worktree("project-ws-reopen-held", &wt.worktree_path, false)
        .await
        .expect("remove the checkout");
    repo.git(&["checkout", &wt.branch_name]);

    let error = ws
        .reopen_worktree(reopen_request(&repo, &wt, "ws-reopen-held"))
        .await
        .expect_err("a branch held by the main checkout is refused");
    assert_eq!(error.code, ErrorCode::WorktreeConflict);
    assert!(
        !wt.worktree_path.exists(),
        "a refused reopen leaves no partial checkout"
    );
    repo.git(&["checkout", "main"]);
}
