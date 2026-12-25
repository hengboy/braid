//! Behavior tests for external worktree lifecycle and lossless checkpoints.
//! Traceability: REQ-001/REQ-002 -> AC-001/AC-002/AC-003/AC-004.
//! All state is driven through `GitWorkspacePort` against real temporary Git repositories.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

use braid_core::ports::{
    CheckpointDeletion, CheckpointRequest, CheckpointRestoreRequest, GitWorkspacePort, PortError,
    WorktreeBootstrapRequest, WorktreeCheckout, WorktreeFinishRequest, WorktreeMergeRequest,
    WorktreeReopenRequest, WorktreeRequest,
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
    let short: String = workspace_id
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .flat_map(char::to_lowercase)
        .take(8)
        .collect();
    let prefix = format!("{short:0<8}");
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in workspace_id.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{prefix}-0000-4000-8000-{:012x}", hash & 0xffff_ffff_ffff)
}

fn request(repo: &Repo, workspace_id: &str) -> WorktreeRequest {
    WorktreeRequest {
        project_id: format!("project-{workspace_id}"),
        repository_root: repo.root.clone(),
        base_branch: Some("main".to_owned()),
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
        braid_core::worktree_naming::placeholder_branch_name(&thread_id),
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
    let expected_branch = braid_core::worktree_naming::placeholder_branch_name(&thread_id);
    assert_eq!(wt.branch_name, expected_branch);
    assert_eq!(
        wt.branch_name,
        format!("other/{}", &thread_id[thread_id.len() - 6..]),
        "branch is the placeholder derived from the thread id"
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

    let expected_directory = braid_core::worktree_naming::worktree_directory_name(&expected_branch);
    let name = wt
        .worktree_path
        .file_name()
        .expect("worktree name")
        .to_string_lossy();
    assert_eq!(name, expected_directory.as_str());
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
        let expected_branch = braid_core::worktree_naming::placeholder_branch_name(&thread_id);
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
            braid_core::worktree_naming::worktree_directory_name(&expected_branch).as_str(),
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
async fn worktree_defaults_to_current_branch_when_no_conventional_default_exists() {
    let repo = Repo::init("develop-default");
    repo.write("f.txt", "base\n");
    repo.commit("base");
    repo.git(&["branch", "-m", "develop"]);
    repo.write("f.txt", "develop commit\n");
    let develop_head = repo.commit("develop work");
    let root = root_for("develop-default");
    let ws = git_workspace(&root);

    let mut req = request(&repo, "ws-develop");
    req.base_branch = None;
    let wt = ws.create_worktree(req).await.expect("create worktree");

    assert_eq!(wt.base_branch, "develop");
    assert_eq!(
        repo.stdout_at(&wt.worktree_path, &["rev-parse", "HEAD"]),
        develop_head,
        "the worktree starts at the develop commit"
    );
}

#[tokio::test]
async fn worktree_rejects_explicit_missing_base_branch_without_creating_worktree() {
    let repo = Repo::init("develop-explicit-missing");
    repo.write("f.txt", "base\n");
    repo.commit("base");
    repo.git(&["branch", "-m", "develop"]);
    let root = root_for("develop-explicit-missing");
    let ws = git_workspace(&root);

    let workspace_id = "ws-missing-base";
    let result = ws.create_worktree(request(&repo, workspace_id)).await;
    assert_port_error(result, ErrorCode::ValidationFailed);

    let thread_id = thread_id_for(workspace_id);
    let branch_name = braid_core::worktree_naming::placeholder_branch_name(&thread_id);
    let expected_path = root
        .join(repo.root.file_name().expect("repo basename"))
        .join(branch_name.replace('/', "-"));
    assert!(
        !expected_path.exists(),
        "a refused base leaves no worktree path behind"
    );
    assert!(
        !repo
            .git_result_at(
                &repo.root,
                &[
                    "show-ref",
                    "--verify",
                    "--quiet",
                    &format!("refs/heads/{branch_name}")
                ],
            )
            .status
            .success(),
        "a refused base creates no thread branch"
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

const SUB_BACKEND: &str = "backend/isp-a";
const SUB_FRONTEND: &str = "frontend/web";

fn develop_fixture_repo(tag: &str) -> Repo {
    let repo = Repo::init(tag);
    repo.git(&["symbolic-ref", "HEAD", "refs/heads/develop"]);
    repo
}

fn request_on(repo: &Repo, workspace_id: &str, base: Option<&str>) -> WorktreeRequest {
    let mut req = request(repo, workspace_id);
    req.base_branch = base.map(str::to_owned);
    req
}

fn reopen_request_with_base(
    repo: &Repo,
    wt: &WorktreeCheckout,
    workspace_id: &str,
    base: Option<&str>,
) -> WorktreeReopenRequest {
    let mut req = reopen_request(repo, wt, workspace_id);
    req.base_branch = base.map(str::to_owned);
    req
}

/// Superproject with two absorbed (`git submodule add`) submodules on `develop`.
fn super_with_absorbed_submodules(tag: &str) -> Repo {
    let superproject = develop_fixture_repo(tag);
    superproject.write("top.txt", "base\n");
    superproject.commit("base");
    let backend = develop_fixture_repo(&format!("{tag}-backend-origin"));
    backend.write("a.txt", "base\n");
    backend.commit("base");
    let frontend = develop_fixture_repo(&format!("{tag}-frontend-origin"));
    frontend.write("b.txt", "base\n");
    frontend.commit("base");
    for (origin, path) in [(&backend, SUB_BACKEND), (&frontend, SUB_FRONTEND)] {
        superproject.git(&[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            origin.root.to_str().expect("utf8 origin path"),
            path,
        ]);
        superproject.git_at(
            &superproject.root.join(path),
            &["config", "commit.gpgsign", "false"],
        );
    }
    superproject.commit("add submodules");
    superproject
}

/// Superproject whose submodule main checkouts each own a `.git` directory (isp-repos layout).
fn super_with_nested_submodules(tag: &str) -> Repo {
    let superproject = develop_fixture_repo(tag);
    superproject.write("top.txt", "base\n");
    superproject.commit("base");
    for (path, file) in [(SUB_BACKEND, "a.txt"), (SUB_FRONTEND, "b.txt")] {
        let main = superproject.root.join(path);
        std::fs::create_dir_all(&main).expect("create nested submodule dir");
        superproject.git_at(&main, &["init", "-q", "-b", "develop"]);
        superproject.git_at(&main, &["config", "commit.gpgsign", "false"]);
        superproject.write_at(&main, file, "base\n");
        superproject.commit_at(&main, "base");
    }
    let gitmodules = format!(
        "[submodule \"{SUB_BACKEND}\"]\n\tpath = {SUB_BACKEND}\n\turl = ./{SUB_BACKEND}\n\
         [submodule \"{SUB_FRONTEND}\"]\n\tpath = {SUB_FRONTEND}\n\turl = ./{SUB_FRONTEND}\n"
    );
    superproject.write(".gitmodules", &gitmodules);
    superproject.git(&["add", ".gitmodules", SUB_BACKEND, SUB_FRONTEND]);
    superproject.commit("add nested submodules");
    superproject
}

const RECURSIVE_TOP: &str = "backend/isp-top";
const RECURSIVE_NESTED: &str = "backend/isp-top/deep/nested";

/// Superproject whose submodule itself contains a nested submodule, initialized recursively.
fn super_with_recursive_submodule(tag: &str) -> Repo {
    let nested_origin = Repo::init(&format!("{tag}-nested-origin"));
    nested_origin.write("n.txt", "nested\n");
    nested_origin.commit("nested base");
    let top_origin = Repo::init(&format!("{tag}-top-origin"));
    top_origin.write("t.txt", "top\n");
    top_origin.commit("top base");
    top_origin.git(&[
        "-c",
        "protocol.file.allow=always",
        "submodule",
        "add",
        "-q",
        nested_origin.root.to_str().expect("utf8 origin path"),
        "deep/nested",
    ]);
    let nested_main = top_origin.root.join("deep/nested");
    top_origin.git_at(&nested_main, &["config", "commit.gpgsign", "false"]);
    top_origin.commit("add nested");
    let superproject = Repo::init(tag);
    superproject.write("top.txt", "base\n");
    superproject.commit("base");
    superproject.git(&[
        "-c",
        "protocol.file.allow=always",
        "submodule",
        "add",
        "-q",
        top_origin.root.to_str().expect("utf8 origin path"),
        RECURSIVE_TOP,
    ]);
    let top_main = superproject.root.join(RECURSIVE_TOP);
    superproject.git_at(&top_main, &["config", "commit.gpgsign", "false"]);
    superproject.commit("add top");
    superproject.git(&[
        "-c",
        "protocol.file.allow=always",
        "submodule",
        "update",
        "--init",
        "--recursive",
    ]);
    superproject
}

fn canonical_path(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

fn canonical_path_any(path: &Path) -> PathBuf {
    if let Ok(canonical) = path.canonicalize() {
        return canonical;
    }
    let mut missing = Vec::new();
    let mut current = path;
    while let Some(parent) = current.parent() {
        if let Some(name) = current.file_name() {
            missing.push(name.to_os_string());
        }
        if let Ok(canonical) = parent.canonicalize() {
            let mut result = canonical;
            for name in missing.iter().rev() {
                result.push(name);
            }
            return result;
        }
        current = parent;
    }
    path.to_path_buf()
}

fn worktree_listed(repo: &Repo, runner: &Path, worktree_path: &Path) -> bool {
    let listing = repo.stdout_at(runner, &["worktree", "list", "--porcelain"]);
    let target = canonical_path_any(worktree_path);
    listing
        .lines()
        .filter_map(|line| line.strip_prefix("worktree "))
        .any(|listed| canonical_path_any(Path::new(listed)) == target)
}

fn local_branch_present(repo: &Repo, dir: &Path, branch: &str) -> bool {
    repo.git_result_at(
        dir,
        &[
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ],
    )
    .status
    .success()
}

fn worktree_lock_matches(
    repo: &Repo,
    runner: &Path,
    worktree_path: &Path,
    workspace_id: &str,
) -> bool {
    let listing = repo.stdout_at(runner, &["worktree", "list", "--porcelain"]);
    let target = canonical_path(worktree_path);
    let reason = format!("braid workspace {workspace_id}");
    listing.split("\n\n").any(|block| {
        let mut path_matches = false;
        let mut lock_matches = false;
        for line in block.lines() {
            if let Some(path) = line.strip_prefix("worktree ") {
                path_matches = canonical_path(Path::new(path)) == target;
            } else if let Some(rest) = line.strip_prefix("locked") {
                lock_matches = rest.trim() == reason;
            }
        }
        path_matches && lock_matches
    })
}

fn assert_submodule_worktree(
    repo: &Repo,
    parent_wt: &Path,
    sub_path: &str,
    branch: &str,
    base_commit: &str,
    workspace_id: &str,
) {
    let sub_main = repo.root.join(sub_path);
    let sub_wt = parent_wt.join(sub_path);
    assert!(
        sub_wt.join(".git").exists(),
        "{sub_path} has its own linked worktree git entry"
    );
    assert_eq!(
        repo.stdout_at(&sub_wt, &["symbolic-ref", "--short", "HEAD"]),
        branch,
        "{sub_path} worktree sits on the thread branch"
    );
    assert_eq!(
        repo.stdout_at(&sub_wt, &["rev-parse", "HEAD"]),
        base_commit,
        "{sub_path} worktree starts at the expected base"
    );
    let main_common = repo.stdout_at(
        &sub_main,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    );
    let wt_common = repo.stdout_at(
        &sub_wt,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    );
    assert_eq!(
        canonical_path(Path::new(&main_common)),
        canonical_path(Path::new(&wt_common)),
        "{sub_path} linked worktree shares the submodule repository"
    );
    assert!(
        worktree_lock_matches(repo, &sub_main, &sub_wt, workspace_id),
        "{sub_path} worktree is locked for the workspace"
    );
}

#[tokio::test]
async fn create_with_absorbed_submodules_creates_locked_linked_worktrees() {
    let repo = super_with_absorbed_submodules("sub-create-absorbed");
    let root = root_for("sub-create-absorbed");
    let ws = git_workspace(&root);
    let id = "ws-sub-absorbed";

    let wt = ws
        .create_worktree(request_on(&repo, id, Some("develop")))
        .await
        .expect("create worktree with absorbed submodules");
    assert_eq!(wt.base_branch, "develop");
    assert_eq!(
        repo.stdout_at(&wt.worktree_path, &["status", "--porcelain"]),
        "",
        "a fresh cross-repository worktree is clean"
    );
    for (path, file) in [(SUB_BACKEND, "a.txt"), (SUB_FRONTEND, "b.txt")] {
        let sub_main = repo.root.join(path);
        let base = repo.stdout_at(&sub_main, &["rev-parse", "develop"]);
        assert_submodule_worktree(&repo, &wt.worktree_path, path, &wt.branch_name, &base, id);
        assert_eq!(
            std::fs::read_to_string(wt.worktree_path.join(path).join(file))
                .expect("submodule worktree file"),
            "base\n"
        );
    }
    assert!(repo.is_clean(), "main checkout stays clean");
}

#[tokio::test]
async fn create_with_nested_git_directory_submodules_creates_worktrees() {
    let repo = super_with_nested_submodules("sub-create-nested");
    for path in [SUB_BACKEND, SUB_FRONTEND] {
        assert!(
            repo.root.join(path).join(".git").is_dir(),
            "{path} uses the independent .git directory layout"
        );
    }
    let root = root_for("sub-create-nested");
    let ws = git_workspace(&root);
    let id = "ws-sub-nested";

    let wt = ws
        .create_worktree(request_on(&repo, id, Some("develop")))
        .await
        .expect("create worktree with nested submodules");
    for path in [SUB_BACKEND, SUB_FRONTEND] {
        let base = repo.stdout_at(&repo.root.join(path), &["rev-parse", "develop"]);
        assert_submodule_worktree(&repo, &wt.worktree_path, path, &wt.branch_name, &base, id);
    }
    assert_eq!(
        repo.stdout_at(
            &wt.worktree_path,
            &["status", "--porcelain", "--ignore-submodules=all"]
        ),
        "",
        "parent status is clean ignoring submodules"
    );
}

#[tokio::test]
async fn create_skips_uninitialized_submodule_without_failing() {
    let repo = super_with_absorbed_submodules("sub-create-uninit");
    repo.git(&["submodule", "deinit", "-f", SUB_FRONTEND]);
    assert!(
        !repo.root.join(SUB_FRONTEND).join(".git").exists(),
        "fixture frontend submodule is uninitialized"
    );
    let root = root_for("sub-create-uninit");
    let ws = git_workspace(&root);
    let id = "ws-sub-uninit";

    let wt = ws
        .create_worktree(request_on(&repo, id, Some("develop")))
        .await
        .expect("uninitialized submodule is skipped");
    let backend_base = repo.stdout_at(&repo.root.join(SUB_BACKEND), &["rev-parse", "develop"]);
    assert_submodule_worktree(
        &repo,
        &wt.worktree_path,
        SUB_BACKEND,
        &wt.branch_name,
        &backend_base,
        id,
    );
    let untouched = wt.worktree_path.join(SUB_FRONTEND);
    assert!(
        !untouched.join(".git").exists(),
        "uninitialized submodule directory stays an empty placeholder"
    );
    assert!(
        std::fs::read_dir(&untouched)
            .map(|mut entries| entries.next().is_none())
            .unwrap_or(true),
        "uninitialized placeholder stays empty"
    );
}

#[tokio::test]
async fn create_rejects_missing_base_and_rolls_back_partial_submodule_failure() {
    let repo = super_with_absorbed_submodules("sub-missing-parent");
    let root = root_for("sub-missing-parent");
    let ws = git_workspace(&root);
    let id = "ws-missing-parent";
    let branch = braid_core::worktree_naming::placeholder_branch_name(&thread_id_for(id));
    let expected = root
        .join(repo.root.file_name().expect("repo basename"))
        .join(branch.replace('/', "-"));

    assert_port_error(
        ws.create_worktree(request_on(&repo, id, Some("no-such-parent-base")))
            .await,
        ErrorCode::ValidationFailed,
    );
    assert!(
        !expected.exists(),
        "no partial top worktree for missing parent base"
    );
    assert!(
        !repo
            .git_result_at(
                &repo.root,
                &[
                    "show-ref",
                    "--verify",
                    "--quiet",
                    &format!("refs/heads/{branch}")
                ]
            )
            .status
            .success(),
        "no top thread branch for missing parent base"
    );
    for path in [SUB_BACKEND, SUB_FRONTEND] {
        let sub_main = repo.root.join(path);
        assert!(
            !repo
                .git_result_at(
                    &sub_main,
                    &[
                        "show-ref",
                        "--verify",
                        "--quiet",
                        &format!("refs/heads/{branch}")
                    ]
                )
                .status
                .success(),
            "no submodule thread branch for missing parent base: {path}"
        );
        assert!(!expected.join(path).exists());
    }

    // The top-level add succeeds, then the second submodule has no usable base: every created
    // submodule worktree and the top-level worktree/branch are rolled back.
    let repo = super_with_absorbed_submodules("sub-missing-submodule-base");
    let root = root_for("sub-missing-submodule-base");
    let ws = git_workspace(&root);
    let id = "ws-missing-sub-base";
    let branch = braid_core::worktree_naming::placeholder_branch_name(&thread_id_for(id));
    let expected = root
        .join(repo.root.file_name().expect("repo basename"))
        .join(branch.replace('/', "-"));
    let broken_main = repo.root.join(SUB_FRONTEND);
    repo.git_at(
        &broken_main,
        &["checkout", "-q", "--orphan", "detached-only"],
    );
    repo.write_at(&broken_main, "b.txt", "detached only\n");
    repo.commit_at(&broken_main, "detached only");
    repo.git_at(&broken_main, &["branch", "-D", "develop"]);
    repo.git_at(&broken_main, &["remote", "remove", "origin"]);
    repo.git_at(&broken_main, &["reflog", "expire", "--expire=now", "--all"]);
    repo.git_at(&broken_main, &["gc", "--prune=now", "-q"]);

    assert_port_error(
        ws.create_worktree(request_on(&repo, id, Some("develop")))
            .await,
        ErrorCode::ValidationFailed,
    );
    assert!(!expected.exists(), "top-level worktree is rolled back");
    assert!(
        !repo
            .git_result_at(
                &repo.root,
                &[
                    "show-ref",
                    "--verify",
                    "--quiet",
                    &format!("refs/heads/{branch}")
                ]
            )
            .status
            .success(),
        "top-level thread branch is rolled back"
    );
    for path in [SUB_BACKEND, SUB_FRONTEND] {
        let sub_main = repo.root.join(path);
        assert!(
            !repo
                .git_result_at(
                    &sub_main,
                    &[
                        "show-ref",
                        "--verify",
                        "--quiet",
                        &format!("refs/heads/{branch}")
                    ]
                )
                .status
                .success(),
            "submodule thread branch is rolled back: {path}"
        );
        let listing = repo.stdout_at(&sub_main, &["worktree", "list", "--porcelain"]);
        assert!(
            !listing.contains(&expected.join(path).to_string_lossy().into_owned()),
            "submodule worktree registration is rolled back: {path}"
        );
        assert!(!expected.join(path).exists());
    }
}

#[tokio::test]
async fn remove_clean_worktree_with_submodule_worktrees_unforced_and_refuses_dirty() {
    let repo = super_with_nested_submodules("sub-remove");
    let root = root_for("sub-remove");
    let ws = git_workspace(&root);
    let id = "ws-sub-remove";
    let wt = ws
        .create_worktree(request_on(&repo, id, Some("develop")))
        .await
        .expect("create worktree");

    // Committed submodule work ahead of the parent gitlink still counts as clean.
    let backend_wt = wt.worktree_path.join(SUB_BACKEND);
    repo.write_at(&backend_wt, "a.txt", "advanced sub branch\n");
    repo.commit_at(&backend_wt, "advanced sub branch");
    ws.remove_worktree(&format!("project-{id}"), &wt.worktree_path, false)
        .await
        .expect("clean removal without force succeeds with submodule worktrees");
    assert!(!wt.worktree_path.exists(), "parent directory is removed");
    assert!(
        !repo
            .stdout(&["worktree", "list", "--porcelain"])
            .contains(&wt.worktree_path.to_string_lossy().into_owned()),
        "parent worktree registration is removed"
    );
    for path in [SUB_BACKEND, SUB_FRONTEND] {
        let sub_main = repo.root.join(path);
        let sub_wt = wt.worktree_path.join(path);
        assert!(!sub_wt.exists());
        assert!(
            !repo
                .stdout_at(&sub_main, &["worktree", "list", "--porcelain"])
                .contains(&sub_wt.to_string_lossy().into_owned()),
            "submodule worktree registration is removed: {path}"
        );
    }

    let dirty = ws
        .create_worktree(request_on(&repo, id, Some("develop")))
        .await
        .expect("create second worktree");
    let dirty_sub = dirty.worktree_path.join(SUB_FRONTEND);
    repo.write_at(&dirty_sub, "b.txt", "uncommitted sub edit\n");
    assert_port_error(
        ws.remove_worktree(&format!("project-{id}"), &dirty.worktree_path, false)
            .await,
        ErrorCode::DirtyWorktree,
    );
    assert!(
        dirty_sub.exists(),
        "dirty submodule worktree survives refusal"
    );
    assert_eq!(
        std::fs::read_to_string(dirty_sub.join("b.txt")).expect("read dirty sub file"),
        "uncommitted sub edit\n"
    );
    ws.remove_worktree(&format!("project-{id}"), &dirty.worktree_path, true)
        .await
        .expect("forced removal succeeds");
    assert!(!dirty.worktree_path.exists());
    assert!(!dirty_sub.exists());
    for path in [SUB_BACKEND, SUB_FRONTEND] {
        let sub_main = repo.root.join(path);
        let sub_wt = dirty.worktree_path.join(path);
        assert!(
            !repo
                .stdout_at(&sub_main, &["worktree", "list", "--porcelain"])
                .contains(&sub_wt.to_string_lossy().into_owned())
        );
    }
}

#[tokio::test]
async fn reopen_restores_parent_and_submodule_worktrees_without_resetting_commits() {
    let repo = super_with_absorbed_submodules("sub-reopen");
    let root = root_for("sub-reopen");
    let ws = git_workspace(&root);
    let id = "ws-sub-reopen";
    let wt = ws
        .create_worktree(request_on(&repo, id, Some("develop")))
        .await
        .expect("create worktree");
    let backend_wt = wt.worktree_path.join(SUB_BACKEND);
    repo.write_at(&backend_wt, "a.txt", "sub work\n");
    let sub_commit = repo.commit_at(&backend_wt, "sub work");
    ws.remove_worktree(&format!("project-{id}"), &wt.worktree_path, false)
        .await
        .expect("remove clean worktree");
    assert!(!wt.worktree_path.exists());
    // Delete the other submodule's thread branch so reopen must recreate it from its base.
    let frontend_main = repo.root.join(SUB_FRONTEND);
    repo.git_at(&frontend_main, &["branch", "-D", &wt.branch_name]);
    let frontend_base = repo.stdout_at(&frontend_main, &["rev-parse", "develop"]);

    let reopened = ws
        .reopen_worktree(reopen_request_with_base(&repo, &wt, id, Some("develop")))
        .await
        .expect("reopen restores the parent and submodules");
    assert!(reopened.created, "parent checkout was recreated");
    assert!(!reopened.branch_recreated, "parent branch still existed");
    assert_submodule_worktree(
        &repo,
        &wt.worktree_path,
        SUB_BACKEND,
        &wt.branch_name,
        &sub_commit,
        id,
    );
    assert_submodule_worktree(
        &repo,
        &wt.worktree_path,
        SUB_FRONTEND,
        &wt.branch_name,
        &frontend_base,
        id,
    );
}

#[tokio::test]
async fn reopen_refuses_an_occupied_submodule_path_without_deleting_it() {
    let repo = super_with_absorbed_submodules("sub-reopen-conflict");
    let root = root_for("sub-reopen-conflict");
    let ws = git_workspace(&root);
    let id = "ws-sub-reopen-conflict";
    let wt = ws
        .create_worktree(request_on(&repo, id, Some("develop")))
        .await
        .expect("create worktree");
    let backend_main = repo.root.join(SUB_BACKEND);
    let backend_wt = wt.worktree_path.join(SUB_BACKEND);
    let backend_wt_text = backend_wt.to_string_lossy().into_owned();
    repo.git_at(&backend_main, &["worktree", "unlock", &backend_wt_text]);
    repo.git_at(&backend_main, &["worktree", "remove", &backend_wt_text]);
    repo.write_at(&backend_wt, "foreign.txt", "operator file\n");

    let error = ws
        .reopen_worktree(reopen_request_with_base(&repo, &wt, id, Some("develop")))
        .await
        .expect_err("occupied submodule path is refused");
    assert_eq!(error.code, ErrorCode::WorktreeConflict);
    assert_eq!(
        std::fs::read_to_string(backend_wt.join("foreign.txt")).expect("foreign file survives"),
        "operator file\n"
    );
    assert!(
        wt.worktree_path.exists(),
        "adopted parent checkout stays intact"
    );
}

#[tokio::test]
async fn ensure_worktree_locked_restores_submodule_worktree_locks() {
    let repo = super_with_absorbed_submodules("sub-relock");
    let root = root_for("sub-relock");
    let ws = git_workspace(&root);
    let id = "ws-sub-relock";
    let wt = ws
        .create_worktree(request_on(&repo, id, Some("develop")))
        .await
        .expect("create worktree");
    let backend_main = repo.root.join(SUB_BACKEND);
    let backend_wt = wt.worktree_path.join(SUB_BACKEND);
    let backend_wt_text = backend_wt.to_string_lossy().into_owned();
    repo.git_at(&backend_main, &["worktree", "unlock", &backend_wt_text]);
    assert!(!worktree_lock_matches(
        &repo,
        &backend_main,
        &backend_wt,
        id
    ));

    let reason = braid_core::ports::worktree_lock_reason(id);
    ws.ensure_worktree_locked(&format!("project-{id}"), &wt.worktree_path, &reason)
        .await
        .expect("startup lock pass succeeds");
    assert!(
        worktree_lock_matches(&repo, &backend_main, &backend_wt, id),
        "startup pass re-locks the submodule worktree"
    );
}

#[tokio::test]
async fn finish_commits_and_merges_submodule_worktrees_and_parent_changes() {
    let repo = super_with_nested_submodules("sub-finish");
    let root = root_for("sub-finish");
    let ws = git_workspace(&root);
    let id = "ws-sub-finish";
    let wt = ws
        .create_worktree(request_on(&repo, id, Some("develop")))
        .await
        .expect("create worktree");
    repo.write_at(&wt.worktree_path, "top.txt", "parent edit\n");
    repo.write_at(&wt.worktree_path, "new.txt", "new parent file\n");
    let backend_wt = wt.worktree_path.join(SUB_BACKEND);
    let frontend_wt = wt.worktree_path.join(SUB_FRONTEND);
    repo.write_at(&backend_wt, "a.txt", "backend edit\n");
    repo.write_at(&frontend_wt, "b.txt", "frontend edit\n");

    let outcome = ws
        .finish_worktree(WorktreeFinishRequest {
            project_id: format!("project-{id}"),
            worktree_path: wt.worktree_path.clone(),
            merge_target_branch: "develop".to_owned(),
            message: "braid: finish submodules".to_owned(),
        })
        .await
        .expect("finish succeeds");
    let commit_sha = outcome.commit_sha.expect("parent changes get a commit");
    assert_eq!(outcome.merged_commit_sha.len(), 40);
    assert_eq!(
        repo.stdout_at(&wt.worktree_path, &["rev-parse", "HEAD"]),
        commit_sha
    );
    assert_eq!(
        repo.stdout_at(&wt.worktree_path, &["log", "-1", "--pretty=%s"]),
        "braid: finish submodules",
        "parent commit carries the finish message"
    );
    assert_eq!(
        std::fs::read_to_string(wt.worktree_path.join("top.txt")).expect("parent edit"),
        "parent edit\n"
    );
    assert_eq!(
        std::fs::read_to_string(wt.worktree_path.join("new.txt")).expect("new parent file"),
        "new parent file\n"
    );
    assert_eq!(
        repo.stdout_at(&wt.worktree_path, &["status", "--porcelain"]),
        "",
        "parent worktree is plain clean after finish"
    );

    for (path, file, content) in [
        (SUB_BACKEND, "a.txt", "backend edit\n"),
        (SUB_FRONTEND, "b.txt", "frontend edit\n"),
    ] {
        let sub_main = repo.root.join(path);
        let sub_wt = wt.worktree_path.join(path);
        let sub_target = repo.stdout_at(&sub_main, &["rev-parse", "develop"]);
        assert_eq!(
            repo.stdout_at(&sub_wt, &["rev-parse", "HEAD"]),
            sub_target,
            "submodule worktree is synchronized with the final target commit"
        );
        assert_eq!(
            repo.stdout_at(&sub_main, &["log", "-1", "--pretty=%s", "develop^2"]),
            "braid: finish submodules",
            "submodule worktree commit carries the finish message"
        );
        assert_eq!(
            std::fs::read_to_string(sub_main.join(file)).expect("submodule target content"),
            content,
            "submodule change reached its target branch"
        );
        assert!(
            repo.git_result_at(
                &sub_main,
                &["merge-base", "--is-ancestor", "develop^2", "develop"]
            )
            .status
            .success(),
            "submodule thread branch is merged into the submodule target"
        );
        assert_eq!(
            repo.stdout_at(&sub_wt, &["status", "--porcelain"]),
            "",
            "submodule worktree is plain clean after finish"
        );
        assert_eq!(
            repo.stdout_at(&wt.worktree_path, &["rev-parse", &format!("HEAD:{path}")]),
            sub_target,
            "parent branch gitlink points at the merged submodule target commit"
        );
        assert_eq!(
            repo.stdout(&["rev-parse", &format!("develop:{path}")]),
            sub_target,
            "merged parent develop gitlink points at the merged submodule target commit"
        );
    }

    assert!(
        repo.git_result_at(
            &repo.root,
            &["merge-base", "--is-ancestor", &commit_sha, "develop"]
        )
        .status
        .success(),
        "parent branch is merged into parent develop"
    );
    assert_eq!(
        repo.stdout(&["rev-parse", "develop"]),
        outcome.merged_commit_sha
    );
    assert_eq!(
        std::fs::read_to_string(repo.root.join("top.txt")).expect("main parent edit"),
        "parent edit\n"
    );
    assert!(
        repo.is_clean(),
        "main superproject checkout is clean with consistent submodule pointers"
    );

    ws.remove_worktree(&format!("project-{id}"), &wt.worktree_path, false)
        .await
        .expect("clean removal after finish succeeds");
    assert!(!wt.worktree_path.exists());
    for path in [SUB_BACKEND, SUB_FRONTEND] {
        let sub_main = repo.root.join(path);
        let sub_wt = wt.worktree_path.join(path);
        assert!(
            !repo
                .stdout_at(&sub_main, &["worktree", "list", "--porcelain"])
                .contains(&sub_wt.to_string_lossy().into_owned()),
            "submodule worktree registration is removed after finish: {path}"
        );
    }
}

#[tokio::test]
async fn merge_integrates_committed_submodule_work_and_updates_parent_gitlink() {
    let repo = super_with_absorbed_submodules("sub-merge");
    let root = root_for("sub-merge");
    let ws = git_workspace(&root);
    let id = "ws-sub-merge";
    let wt = ws
        .create_worktree(request_on(&repo, id, Some("develop")))
        .await
        .expect("create worktree");
    let backend_wt = wt.worktree_path.join(SUB_BACKEND);
    repo.write_at(&backend_wt, "a.txt", "sub merge edit\n");
    let sub_branch_head = repo.commit_at(&backend_wt, "sub work");
    let backend_main = repo.root.join(SUB_BACKEND);
    let frontend_main = repo.root.join(SUB_FRONTEND);
    let frontend_before = repo.stdout_at(&frontend_main, &["rev-parse", "develop"]);

    let outcome = ws
        .merge_worktree(WorktreeMergeRequest {
            project_id: format!("project-{id}"),
            worktree_path: wt.worktree_path.clone(),
            merge_target_branch: "develop".to_owned(),
        })
        .await
        .expect("merge succeeds");
    assert_eq!(outcome.merged_commit_sha.len(), 40);
    assert_eq!(
        repo.stdout(&["rev-parse", "develop"]),
        outcome.merged_commit_sha
    );
    let backend_target = repo.stdout_at(&backend_main, &["rev-parse", "develop"]);
    assert!(
        repo.git_result_at(
            &backend_main,
            &["merge-base", "--is-ancestor", &sub_branch_head, "develop"]
        )
        .status
        .success(),
        "submodule branch is merged into the submodule target"
    );
    assert_eq!(
        std::fs::read_to_string(backend_main.join("a.txt")).expect("submodule target content"),
        "sub merge edit\n"
    );
    assert_eq!(
        repo.stdout_at(&backend_wt, &["rev-parse", "HEAD"]),
        backend_target,
        "submodule worktree branch is synchronized with the merged target"
    );
    assert!(
        repo.git_result_at(
            &backend_main,
            &["merge-base", "--is-ancestor", &sub_branch_head, "develop"]
        )
        .status
        .success(),
        "submodule worktree commit is contained in the merged target"
    );
    assert_eq!(
        repo.stdout_at(&wt.worktree_path, &["status", "--porcelain"]),
        "",
        "parent worktree is plain clean after merge"
    );
    assert_eq!(
        repo.stdout_at(&backend_wt, &["status", "--porcelain"]),
        "",
        "submodule worktree is plain clean after merge"
    );
    let parent_branch_head = repo.stdout_at(&wt.worktree_path, &["rev-parse", "HEAD"]);
    assert_eq!(
        repo.stdout_at(&wt.worktree_path, &["log", "-1", "--pretty=%s"]),
        "braid: update submodule pointers"
    );
    assert_eq!(
        repo.stdout_at(
            &wt.worktree_path,
            &["rev-parse", &format!("HEAD:{SUB_BACKEND}")]
        ),
        backend_target
    );
    assert_eq!(
        repo.stdout_at(
            &wt.worktree_path,
            &["rev-parse", &format!("HEAD:{SUB_FRONTEND}")]
        ),
        frontend_before,
        "untouched submodule gitlink is not changed"
    );
    let changed = repo.stdout_at(
        &wt.worktree_path,
        &["show", "--name-only", "--format=", "HEAD"],
    );
    let changed: Vec<&str> = changed.lines().filter(|line| !line.is_empty()).collect();
    assert_eq!(
        changed,
        vec![SUB_BACKEND],
        "parent pointer commit only stages merged submodules"
    );
    assert!(
        repo.git_result_at(
            &repo.root,
            &[
                "merge-base",
                "--is-ancestor",
                &parent_branch_head,
                "develop"
            ]
        )
        .status
        .success(),
        "parent branch is merged into parent develop"
    );
    assert_eq!(
        repo.stdout(&["rev-parse", &format!("develop:{SUB_BACKEND}")]),
        backend_target
    );
    assert_eq!(
        repo.stdout(&["rev-parse", &format!("develop:{SUB_FRONTEND}")]),
        frontend_before
    );
    assert!(repo.is_clean(), "main superproject checkout stays clean");

    ws.remove_worktree(&format!("project-{id}"), &wt.worktree_path, false)
        .await
        .expect("clean removal after merge succeeds");
}

#[tokio::test]
async fn merge_reports_submodule_conflict_and_aborts_submodule_merge() {
    let repo = super_with_absorbed_submodules("sub-merge-conflict");
    let root = root_for("sub-merge-conflict");
    let ws = git_workspace(&root);
    let id = "ws-sub-merge-conflict";
    let super_develop = repo.stdout(&["rev-parse", "develop"]);
    let wt = ws
        .create_worktree(request_on(&repo, id, Some("develop")))
        .await
        .expect("create worktree");
    let backend_wt = wt.worktree_path.join(SUB_BACKEND);
    repo.write_at(&backend_wt, "a.txt", "branch change\n");
    repo.commit_at(&backend_wt, "branch change");
    let backend_main = repo.root.join(SUB_BACKEND);
    repo.write_at(&backend_main, "a.txt", "target change\n");
    let target_commit = repo.commit_at(&backend_main, "target change");

    let error = ws
        .merge_worktree(WorktreeMergeRequest {
            project_id: format!("project-{id}"),
            worktree_path: wt.worktree_path.clone(),
            merge_target_branch: "develop".to_owned(),
        })
        .await
        .expect_err("submodule merge conflict is surfaced");
    assert_eq!(error.code, ErrorCode::WorktreeConflict);
    assert!(
        error.message.contains(SUB_BACKEND),
        "conflict names the submodule: {}",
        error.message
    );
    assert!(
        !repo
            .git_result_at(
                &backend_main,
                &["rev-parse", "-q", "--verify", "MERGE_HEAD"]
            )
            .status
            .success(),
        "submodule merge is aborted"
    );
    assert_eq!(
        std::fs::read_to_string(backend_main.join("a.txt")).expect("target content survives"),
        "target change\n"
    );
    assert_eq!(
        repo.stdout_at(&backend_main, &["rev-parse", "HEAD"]),
        target_commit
    );
    assert_eq!(
        repo.stdout_at(&backend_main, &["status", "--porcelain"]),
        "",
        "submodule main checkout is clean after aborted merge"
    );
    assert_eq!(
        repo.stdout(&["rev-parse", "develop"]),
        super_develop,
        "parent target branch is unchanged"
    );
    assert_eq!(
        repo.stdout_at(&wt.worktree_path, &["rev-parse", "HEAD"]),
        super_develop,
        "parent source branch gets no pointer commit on submodule conflict"
    );
    assert_eq!(
        repo.stdout_at(
            &wt.worktree_path,
            &["status", "--porcelain", "--ignore-submodules=all"]
        ),
        ""
    );
}

#[tokio::test]
async fn merge_allows_untracked_submodule_main_files_and_rejects_wrong_target_branch() {
    let repo = super_with_absorbed_submodules("sub-merge-untracked");
    let root = root_for("sub-merge-untracked");
    let ws = git_workspace(&root);
    let id = "ws-sub-merge-untracked";
    let wt = ws
        .create_worktree(request_on(&repo, id, Some("develop")))
        .await
        .expect("create worktree");
    let backend_wt = wt.worktree_path.join(SUB_BACKEND);
    repo.write_at(&backend_wt, "a.txt", "sub change\n");
    repo.commit_at(&backend_wt, "sub change");
    let backend_main = repo.root.join(SUB_BACKEND);
    repo.write_at(&backend_main, "untracked-note.txt", "loose file\n");

    ws.merge_worktree(WorktreeMergeRequest {
        project_id: format!("project-{id}"),
        worktree_path: wt.worktree_path.clone(),
        merge_target_branch: "develop".to_owned(),
    })
    .await
    .expect("untracked files in the submodule main checkout do not block merge");
    assert_eq!(
        std::fs::read_to_string(backend_main.join("untracked-note.txt"))
            .expect("untracked survives"),
        "loose file\n"
    );

    let repo = super_with_absorbed_submodules("sub-merge-wrong-branch");
    let root = root_for("sub-merge-wrong-branch");
    let ws = git_workspace(&root);
    let id = "ws-sub-merge-wrong-branch";
    let wt = ws
        .create_worktree(request_on(&repo, id, Some("develop")))
        .await
        .expect("create worktree");
    let backend_wt = wt.worktree_path.join(SUB_BACKEND);
    repo.write_at(&backend_wt, "a.txt", "branch change\n");
    repo.commit_at(&backend_wt, "branch change");
    let backend_main = repo.root.join(SUB_BACKEND);
    repo.git_at(&backend_main, &["checkout", "-q", "-b", "side"]);

    let error = ws
        .merge_worktree(WorktreeMergeRequest {
            project_id: format!("project-{id}"),
            worktree_path: wt.worktree_path.clone(),
            merge_target_branch: "develop".to_owned(),
        })
        .await
        .expect_err("wrong submodule main branch is refused");
    assert_eq!(error.code, ErrorCode::InvalidState);
    assert!(error.message.contains(SUB_BACKEND));
    assert_eq!(
        repo.stdout_at(&backend_main, &["symbolic-ref", "--short", "HEAD"]),
        "side",
        "refused merge leaves the submodule main checkout untouched"
    );
}

#[tokio::test]
async fn finish_works_with_detached_submodule_main_checkouts() {
    let repo = super_with_absorbed_submodules("sub-detached-main");
    let backend_main = repo.root.join(SUB_BACKEND);
    let frontend_main = repo.root.join(SUB_FRONTEND);
    for sub_main in [&backend_main, &frontend_main] {
        repo.git_at(sub_main, &["checkout", "-q", "--detach", "HEAD"]);
        assert!(
            !repo
                .git_result_at(sub_main, &["symbolic-ref", "-q", "HEAD"])
                .status
                .success(),
            "fixture submodule main checkout is detached"
        );
    }
    let root = root_for("sub-detached-main");
    let ws = git_workspace(&root);
    let parent_id = "ws-parent-detached";

    // Parent-only task with detached submodule main checkouts.
    let parent_only = ws
        .create_worktree(request_on(&repo, parent_id, Some("develop")))
        .await
        .expect("create parent-only worktree");
    repo.write_at(&parent_only.worktree_path, "top.txt", "parent only\n");
    ws.finish_worktree(WorktreeFinishRequest {
        project_id: format!("project-{parent_id}"),
        worktree_path: parent_only.worktree_path.clone(),
        merge_target_branch: "develop".to_owned(),
        message: "parent only".to_owned(),
    })
    .await
    .expect("parent-only finish succeeds with detached submodule main checkout");
    assert!(
        repo.is_clean(),
        "parent-only finish leaves the main checkout clean"
    );

    // Task editing a submodule while its main checkout stays detached.
    let id_edit = "ws-sub-detached-edit";
    let wt = ws
        .create_worktree(request_on(&repo, id_edit, Some("develop")))
        .await
        .expect("create worktree with submodule edit");
    let backend_wt = wt.worktree_path.join(SUB_BACKEND);
    repo.write_at(&backend_wt, "a.txt", "sub edit\n");
    repo.write_at(&wt.worktree_path, "top.txt", "parent edit\n");
    ws.finish_worktree(WorktreeFinishRequest {
        project_id: format!("project-{id_edit}"),
        worktree_path: wt.worktree_path.clone(),
        merge_target_branch: "develop".to_owned(),
        message: "sub edit".to_owned(),
    })
    .await
    .expect("submodule edit finish succeeds with detached submodule main checkout");
    assert!(!backend_main.join(".git").is_dir());
    assert_eq!(
        std::fs::read_to_string(backend_main.join("a.txt")).expect("submodule target content"),
        "sub edit\n"
    );
    assert!(
        !repo
            .git_result_at(&backend_main, &["symbolic-ref", "-q", "HEAD"])
            .status
            .success(),
        "submodule main checkout stays detached"
    );
    assert_eq!(
        repo.stdout_at(&backend_main, &["status", "--porcelain"]),
        "",
        "submodule main checkout is clean after the detached sync"
    );
    assert!(repo.is_clean(), "main superproject checkout stays clean");
}

#[tokio::test]
async fn create_starts_submodule_at_pinned_gitlink_when_branch_is_ahead() {
    let repo = super_with_absorbed_submodules("sub-ahead-pin");
    let backend_main = repo.root.join(SUB_BACKEND);
    let pinned = repo.stdout_at(&backend_main, &["rev-parse", "develop"]);
    repo.write_at(&backend_main, "a.txt", "ahead\n");
    let advanced = repo.commit_at(&backend_main, "advance submodule");
    assert_ne!(advanced, pinned);
    let root = root_for("sub-ahead-pin");
    let ws = git_workspace(&root);
    let id = "ws-sub-ahead-pin";

    let wt = ws
        .create_worktree(request_on(&repo, id, Some("develop")))
        .await
        .expect("create worktree");
    let backend_wt = wt.worktree_path.join(SUB_BACKEND);
    assert_eq!(
        repo.stdout_at(&backend_wt, &["rev-parse", "HEAD"]),
        pinned,
        "submodule worktree starts at the recorded gitlink, not the ahead branch head"
    );
    assert_eq!(
        repo.stdout_at(&wt.worktree_path, &["status", "--porcelain"]),
        "",
        "fresh worktree is clean even when the submodule branch advanced"
    );

    let outcome = ws
        .finish_worktree(WorktreeFinishRequest {
            project_id: format!("project-{id}"),
            worktree_path: wt.worktree_path.clone(),
            merge_target_branch: "develop".to_owned(),
            message: "untouched".to_owned(),
        })
        .await
        .expect("finish succeeds");
    assert_eq!(
        outcome.commit_sha, None,
        "untouched workspace makes no commit"
    );
    assert_eq!(
        repo.stdout_at(&backend_main, &["rev-parse", "develop"]),
        advanced,
        "external submodule branch advancement survives"
    );
    assert_eq!(
        repo.stdout_at(&backend_wt, &["rev-parse", "HEAD"]),
        pinned,
        "untouched submodule worktree stays at the recorded gitlink"
    );
    assert_eq!(
        repo.stdout(&["rev-parse", &format!("develop:{SUB_BACKEND}")]),
        pinned,
        "parent gitlink is not silently advanced"
    );
}

#[tokio::test]
async fn checkpoint_captures_and_restores_submodule_worktree_edits() {
    let repo = super_with_absorbed_submodules("sub-checkpoint");
    let root = root_for("sub-checkpoint");
    let ws = git_workspace(&root);
    let id = "ws-sub-checkpoint";
    let wt = ws
        .create_worktree(request_on(&repo, id, Some("develop")))
        .await
        .expect("create worktree");
    let backend_main = repo.root.join(SUB_BACKEND);
    let backend_wt = wt.worktree_path.join(SUB_BACKEND);
    repo.write_at(&backend_wt, "a.txt", "checkpointed\n");
    let snapshot = ws
        .create_checkpoint(CheckpointRequest {
            project_id: format!("project-{id}"),
            thread_id: thread_id_for(id),
            checkpoint_id: "cp-sub".to_owned(),
            worktree_path: wt.worktree_path.clone(),
            kind: CheckpointKind::Turn,
            max_file_bytes: 1024 * 1024,
            max_untracked: 1000,
        })
        .await
        .expect("submodule checkpoint succeeds");

    repo.write_at(&backend_wt, "a.txt", "later\n");
    repo.write_at(&backend_wt, "new.txt", "new file\n");
    let outcome = ws
        .restore_checkpoint(CheckpointRestoreRequest {
            project_id: format!("project-{id}"),
            worktree_path: wt.worktree_path.clone(),
            commit_sha: snapshot.commit_sha.clone(),
            confirm_skipped_files: false,
            skipped_files: snapshot.skipped_files.clone(),
            max_file_bytes: 1024 * 1024,
        })
        .await
        .expect("submodule checkpoint restore succeeds");
    assert!(!outcome.requires_confirmation);
    assert_eq!(
        std::fs::read_to_string(backend_wt.join("a.txt")).expect("restored submodule file"),
        "checkpointed\n",
        "checkpoint restores submodule worktree content"
    );
    assert!(
        !backend_wt.join("new.txt").exists(),
        "checkpoint removes files created inside the submodule after capture"
    );
    assert!(
        repo.git_result_at(&backend_main, &["show-ref", "--verify", &snapshot.git_ref])
            .status
            .success(),
        "submodule repository holds the checkpoint ref"
    );

    ws.delete_checkpoint(CheckpointDeletion {
        project_id: format!("project-{id}"),
        git_ref: snapshot.git_ref.clone(),
        repository_root: repo.root.clone(),
    })
    .await
    .expect("delete checkpoint");
    assert!(
        !repo
            .git_result_at(&backend_main, &["show-ref", "--verify", &snapshot.git_ref])
            .status
            .success(),
        "deleting a checkpoint removes its submodule ref too"
    );
}

#[tokio::test]
async fn nested_submodule_worktrees_create_reopen_finish_and_remove() {
    let repo = super_with_recursive_submodule("sub-recursive-lifecycle");
    let top_main = repo.root.join(RECURSIVE_TOP);
    let nested_main = repo.root.join(RECURSIVE_NESTED);
    let root = root_for("sub-recursive-lifecycle");
    let ws = git_workspace(&root);
    let id = "ws-sub-recursive-lifecycle";
    let wt = ws
        .create_worktree(request_on(&repo, id, Some("main")))
        .await
        .expect("create recursive submodule worktree");
    let top_wt = wt.worktree_path.join(RECURSIVE_TOP);
    let nested_wt = wt.worktree_path.join(RECURSIVE_NESTED);
    assert_eq!(
        std::fs::read_to_string(nested_wt.join("n.txt")).expect("nested worktree file"),
        "nested\n"
    );
    assert_eq!(
        repo.stdout_at(&nested_wt, &["symbolic-ref", "--short", "HEAD"]),
        wt.branch_name,
        "nested submodule worktree is on the thread branch"
    );
    assert_eq!(
        repo.stdout_at(&top_wt, &["symbolic-ref", "--short", "HEAD"]),
        wt.branch_name
    );
    assert_eq!(
        repo.stdout_at(&wt.worktree_path, &["status", "--porcelain"]),
        "",
        "fresh recursive worktree is clean"
    );

    // A clean remove and reopen restores nested worktrees and their branches.
    repo.write_at(&nested_wt, "n.txt", "nested work\n");
    repo.commit_at(&nested_wt, "nested work");
    ws.remove_worktree(&format!("project-{id}"), &wt.worktree_path, false)
        .await
        .expect("clean nested worktree removal succeeds");
    assert!(!wt.worktree_path.exists());
    assert!(!worktree_listed(&repo, &nested_main, &nested_wt));
    ws.reopen_worktree(reopen_request_with_base(&repo, &wt, id, Some("main")))
        .await
        .expect("reopen restores nested worktrees");
    assert_eq!(
        std::fs::read_to_string(nested_wt.join("n.txt")).expect("restored nested worktree file"),
        "nested work\n"
    );
    assert_eq!(
        repo.stdout_at(&nested_wt, &["symbolic-ref", "--short", "HEAD"]),
        wt.branch_name
    );

    // Finish propagates nested -> top -> superproject.
    repo.write_at(&top_wt, "t.txt", "top edit\n");
    repo.write_at(&nested_wt, "n.txt", "nested finish\n");
    let outcome = ws
        .finish_worktree(WorktreeFinishRequest {
            project_id: format!("project-{id}"),
            worktree_path: wt.worktree_path.clone(),
            merge_target_branch: "main".to_owned(),
            message: "nested finish".to_owned(),
        })
        .await
        .expect("nested finish succeeds");
    assert!(outcome.commit_sha.is_some());
    assert_eq!(
        std::fs::read_to_string(nested_main.join("n.txt")).expect("nested target file"),
        "nested finish\n"
    );
    assert_eq!(
        std::fs::read_to_string(top_main.join("t.txt")).expect("top target file"),
        "top edit\n"
    );
    assert_eq!(
        std::fs::read_to_string(repo.root.join(RECURSIVE_NESTED).join("n.txt"))
            .expect("nested path"),
        "nested finish\n"
    );
    assert_eq!(repo.stdout_at(&top_main, &["status", "--porcelain"]), "");
    assert!(repo.is_clean(), "superproject is clean after nested finish");
    ws.remove_worktree(&format!("project-{id}"), &wt.worktree_path, false)
        .await
        .expect("clean removal after nested finish succeeds");
}

#[tokio::test]
async fn merge_integrates_nested_submodule_work() {
    let repo = super_with_recursive_submodule("sub-recursive-merge");
    let top_main = repo.root.join(RECURSIVE_TOP);
    let nested_main = repo.root.join(RECURSIVE_NESTED);
    let root = root_for("sub-recursive-merge");
    let ws = git_workspace(&root);
    let id = "ws-sub-recursive-merge";
    let wt = ws
        .create_worktree(request_on(&repo, id, Some("main")))
        .await
        .expect("create recursive submodule worktree");
    let nested_wt = wt.worktree_path.join(RECURSIVE_NESTED);
    repo.write_at(&nested_wt, "n.txt", "nested merge work\n");
    repo.commit_at(&nested_wt, "nested merge work");
    ws.merge_worktree(WorktreeMergeRequest {
        project_id: format!("project-{id}"),
        worktree_path: wt.worktree_path.clone(),
        merge_target_branch: "main".to_owned(),
    })
    .await
    .expect("nested merge succeeds");
    assert_eq!(
        std::fs::read_to_string(nested_main.join("n.txt")).expect("nested target file"),
        "nested merge work\n"
    );
    assert_eq!(
        std::fs::read_to_string(top_main.join("deep/nested/n.txt")).expect("top nested path"),
        "nested merge work\n"
    );
    assert_eq!(repo.stdout_at(&top_main, &["status", "--porcelain"]), "");
    assert!(repo.is_clean(), "superproject is clean after nested merge");
    ws.remove_worktree(&format!("project-{id}"), &wt.worktree_path, false)
        .await
        .expect("clean removal after nested merge succeeds");
}

#[tokio::test]
async fn checkpoint_captures_and_restores_nested_submodule_worktree_edits() {
    let repo = super_with_recursive_submodule("sub-recursive-checkpoint");
    let root = root_for("sub-recursive-checkpoint");
    let ws = git_workspace(&root);
    let id = "ws-sub-recursive-checkpoint";
    let wt = ws
        .create_worktree(request_on(&repo, id, Some("main")))
        .await
        .expect("create recursive worktree");
    let nested_wt = wt.worktree_path.join(RECURSIVE_NESTED);
    repo.write_at(&nested_wt, "n.txt", "nested checkpointed\n");
    let snapshot = ws
        .create_checkpoint(CheckpointRequest {
            project_id: format!("project-{id}"),
            thread_id: thread_id_for(id),
            checkpoint_id: "cp-nested".to_owned(),
            worktree_path: wt.worktree_path.clone(),
            kind: CheckpointKind::Turn,
            max_file_bytes: 1024 * 1024,
            max_untracked: 1000,
        })
        .await
        .expect("nested checkpoint succeeds");
    repo.write_at(&nested_wt, "n.txt", "nested later\n");
    ws.restore_checkpoint(CheckpointRestoreRequest {
        project_id: format!("project-{id}"),
        worktree_path: wt.worktree_path.clone(),
        commit_sha: snapshot.commit_sha.clone(),
        confirm_skipped_files: false,
        skipped_files: snapshot.skipped_files.clone(),
        max_file_bytes: 1024 * 1024,
    })
    .await
    .expect("nested checkpoint restore succeeds");
    assert_eq!(
        std::fs::read_to_string(nested_wt.join("n.txt")).expect("nested restored file"),
        "nested checkpointed\n"
    );
}

fn expected_worktree_path(root: &Path, repo: &Repo, workspace_id: &str) -> (String, PathBuf) {
    let branch = braid_core::worktree_naming::placeholder_branch_name(&thread_id_for(workspace_id));
    let path = root
        .join(repo.root.file_name().expect("repo basename"))
        .join(branch.replace('/', "-"));
    (branch, path)
}

fn branch_exists_at(repo: &Repo, dir: &Path, branch: &str) -> bool {
    repo.git_result_at(
        dir,
        &[
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ],
    )
    .status
    .success()
}

#[tokio::test]
async fn remove_cleans_missing_locked_submodule_registration() {
    let repo = super_with_absorbed_submodules("sub-remove-missing-locked");
    let root = root_for("sub-remove-missing-locked");
    let ws = git_workspace(&root);
    let id = "ws-sub-remove-missing-locked";
    let wt = ws
        .create_worktree(request_on(&repo, id, Some("develop")))
        .await
        .expect("create worktree");
    let backend_main = repo.root.join(SUB_BACKEND);
    let backend_wt = wt.worktree_path.join(SUB_BACKEND);
    assert!(worktree_listed(&repo, &backend_main, &backend_wt));
    std::fs::remove_dir_all(&backend_wt).expect("simulate vanished submodule worktree");

    ws.remove_worktree(&format!("project-{id}"), &wt.worktree_path, false)
        .await
        .expect("unforced removal cleans a missing locked submodule registration");
    assert!(!wt.worktree_path.exists());
    assert!(
        !worktree_listed(&repo, &backend_main, &backend_wt),
        "locked missing submodule registration is removed"
    );
}

#[tokio::test]
async fn remove_cleans_locked_submodule_registrations_after_parent_disappears() {
    let repo = super_with_absorbed_submodules("sub-remove-parent-missing");
    let root = root_for("sub-remove-parent-missing");
    let ws = git_workspace(&root);
    let id = "ws-sub-remove-parent-missing";
    let wt = ws
        .create_worktree(request_on(&repo, id, Some("develop")))
        .await
        .expect("create worktree");
    let backend_main = repo.root.join(SUB_BACKEND);
    let frontend_main = repo.root.join(SUB_FRONTEND);
    std::fs::remove_dir_all(&wt.worktree_path).expect("simulate vanished parent checkout");

    ws.remove_worktree(&format!("project-{id}"), &wt.worktree_path, false)
        .await
        .expect("missing parent leaf still cleans known submodule registrations");
    for (sub_main, sub_path) in [(&backend_main, SUB_BACKEND), (&frontend_main, SUB_FRONTEND)] {
        let sub_wt = wt.worktree_path.join(sub_path);
        assert!(
            !worktree_listed(&repo, sub_main, &sub_wt),
            "locked submodule registration does not survive parent disappearance: {sub_path}"
        );
    }
    assert!(
        !worktree_listed(&repo, &repo.root, &wt.worktree_path),
        "parent registration is cleaned when the leaf is missing"
    );
    let unknown = git_workspace(&root);
    unknown
        .remove_worktree("unknown-project", &wt.worktree_path, false)
        .await
        .expect("unknown repository root keeps the missing-leaf Ok behavior");
}

#[tokio::test]
async fn reopen_clears_stale_locked_missing_submodule_registration() {
    let repo = super_with_absorbed_submodules("sub-reopen-stale-locked");
    let root = root_for("sub-reopen-stale-locked");
    let ws = git_workspace(&root);
    let id = "ws-sub-reopen-stale-locked";
    let wt = ws
        .create_worktree(request_on(&repo, id, Some("develop")))
        .await
        .expect("create worktree");
    ws.remove_worktree(&format!("project-{id}"), &wt.worktree_path, false)
        .await
        .expect("remove clean worktree");
    let backend_main = repo.root.join(SUB_BACKEND);
    let backend_wt = wt.worktree_path.join(SUB_BACKEND);
    let backend_wt_text = backend_wt.to_string_lossy().into_owned();
    repo.git_at(
        &backend_main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "stale-locked",
            &backend_wt_text,
            "develop",
        ],
    );
    repo.git_at(&backend_main, &["worktree", "lock", &backend_wt_text]);
    std::fs::remove_dir_all(&wt.worktree_path).expect("remove parent dir under stale registration");
    let backend_base = repo.stdout_at(&backend_main, &["rev-parse", "develop"]);
    let frontend_base = repo.stdout_at(&repo.root.join(SUB_FRONTEND), &["rev-parse", "develop"]);

    ws.reopen_worktree(reopen_request_with_base(&repo, &wt, id, Some("develop")))
        .await
        .expect("reopen clears the stale locked missing submodule registration");
    assert_submodule_worktree(
        &repo,
        &wt.worktree_path,
        SUB_BACKEND,
        &wt.branch_name,
        &backend_base,
        id,
    );
    assert_submodule_worktree(
        &repo,
        &wt.worktree_path,
        SUB_FRONTEND,
        &wt.branch_name,
        &frontend_base,
        id,
    );
}

#[tokio::test]
async fn merge_top_conflict_after_submodule_integration_rolls_back_targets_and_source() {
    let repo = super_with_absorbed_submodules("sub-merge-top-conflict");
    let root = root_for("sub-merge-top-conflict");
    let ws = git_workspace(&root);
    let id = "ws-sub-merge-top-conflict";
    let wt = ws
        .create_worktree(request_on(&repo, id, Some("develop")))
        .await
        .expect("create worktree");
    let backend_main = repo.root.join(SUB_BACKEND);
    let frontend_main = repo.root.join(SUB_FRONTEND);
    let backend_target_before = repo.stdout_at(&backend_main, &["rev-parse", "develop"]);
    let frontend_target_before = repo.stdout_at(&frontend_main, &["rev-parse", "develop"]);
    let backend_wt = wt.worktree_path.join(SUB_BACKEND);
    repo.write_at(&backend_wt, "a.txt", "sub branch change\n");
    let sub_branch_head = repo.commit_at(&backend_wt, "sub branch change");
    repo.write_at(&wt.worktree_path, "top.txt", "source side\n");
    let source_head = repo.commit_at(&wt.worktree_path, "source top change");
    repo.write_at(&repo.root, "top.txt", "target side\n");
    let target_head = repo.commit("target top change");

    let error = ws
        .merge_worktree(WorktreeMergeRequest {
            project_id: format!("project-{id}"),
            worktree_path: wt.worktree_path.clone(),
            merge_target_branch: "develop".to_owned(),
        })
        .await
        .expect_err("top-level conflict after submodule integration is surfaced");
    assert_eq!(error.code, ErrorCode::WorktreeConflict);
    assert_eq!(
        repo.stdout(&["rev-parse", "develop"]),
        target_head,
        "top target branch is unchanged"
    );
    assert_eq!(
        repo.stdout_at(&backend_main, &["rev-parse", "develop"]),
        backend_target_before,
        "submodule target branch is rolled back"
    );
    assert_eq!(
        repo.stdout_at(&frontend_main, &["rev-parse", "develop"]),
        frontend_target_before
    );
    assert_eq!(
        repo.stdout_at(&backend_main, &["status", "--porcelain"]),
        "",
        "submodule main checkout is clean after rollback"
    );
    assert_eq!(
        repo.stdout_at(&backend_wt, &["rev-parse", "HEAD"]),
        sub_branch_head,
        "submodule worktree branch returns to its pre-call commit"
    );
    assert_eq!(repo.stdout_at(&backend_wt, &["status", "--porcelain"]), "");
    assert_eq!(
        repo.stdout_at(&wt.worktree_path, &["rev-parse", "HEAD"]),
        source_head,
        "parent source branch pointer commit is rolled back"
    );
    assert_eq!(
        repo.stdout_at(
            &wt.worktree_path,
            &["status", "--porcelain", "--ignore-submodules=all"]
        ),
        "",
        "source worktree remains clean of real edits"
    );
    assert_eq!(
        repo.stdout(&["status", "--porcelain"]),
        "",
        "main top checkout is plain clean"
    );
}

#[tokio::test]
async fn finish_top_conflict_keeps_parent_commit_and_rolls_back_submodule_targets() {
    let repo = super_with_absorbed_submodules("sub-finish-top-conflict");
    let root = root_for("sub-finish-top-conflict");
    let ws = git_workspace(&root);
    let id = "ws-sub-finish-top-conflict";
    let wt = ws
        .create_worktree(request_on(&repo, id, Some("develop")))
        .await
        .expect("create worktree");
    let backend_main = repo.root.join(SUB_BACKEND);
    let frontend_main = repo.root.join(SUB_FRONTEND);
    let backend_target_before = repo.stdout_at(&backend_main, &["rev-parse", "develop"]);
    let frontend_target_before = repo.stdout_at(&frontend_main, &["rev-parse", "develop"]);
    let backend_wt = wt.worktree_path.join(SUB_BACKEND);
    repo.write_at(&backend_wt, "a.txt", "finish backend\n");
    repo.write_at(&wt.worktree_path, "top.txt", "finish source\n");
    repo.write_at(&repo.root, "top.txt", "finish target\n");
    let target_head = repo.commit("finish target change");

    let error = ws
        .finish_worktree(WorktreeFinishRequest {
            project_id: format!("project-{id}"),
            worktree_path: wt.worktree_path.clone(),
            merge_target_branch: "develop".to_owned(),
            message: "braid: finish conflict".to_owned(),
        })
        .await
        .expect_err("top-level finish conflict is surfaced");
    assert_eq!(error.code, ErrorCode::WorktreeConflict);
    assert_eq!(
        repo.stdout_at(&wt.worktree_path, &["log", "-1", "--pretty=%s"]),
        "braid: finish conflict",
        "finish keeps its parent commit after a top conflict"
    );
    assert_eq!(
        repo.stdout_at(&backend_main, &["rev-parse", "develop"]),
        backend_target_before,
        "submodule target branch is rolled back after finish top conflict"
    );
    assert_eq!(
        repo.stdout_at(&frontend_main, &["rev-parse", "develop"]),
        frontend_target_before
    );
    assert_eq!(
        repo.stdout_at(&backend_main, &["status", "--porcelain"]),
        "",
        "submodule main checkout is clean after finish rollback"
    );
    assert_eq!(
        repo.stdout(&["rev-parse", "develop"]),
        target_head,
        "parent target branch is unchanged"
    );
    assert_eq!(
        repo.stdout(&["status", "--porcelain"]),
        "",
        "main top checkout is plain clean after finish conflict"
    );
    let finish_backend_pointer = repo.stdout_at(
        &wt.worktree_path,
        &["rev-parse", &format!("HEAD:{SUB_BACKEND}")],
    );
    assert_eq!(
        repo.stdout_at(&backend_wt, &["rev-parse", "HEAD"]),
        finish_backend_pointer,
        "submodule worktree stays with the parent finish commit gitlink"
    );
    assert_eq!(
        repo.stdout_at(&wt.worktree_path, &["status", "--porcelain"]),
        "",
        "source worktree remains plain clean"
    );
    assert_eq!(repo.stdout_at(&backend_wt, &["status", "--porcelain"]), "");
}

#[tokio::test]
async fn merge_leaves_target_only_submodule_and_parent_pointer_unchanged() {
    let repo = super_with_absorbed_submodules("sub-merge-target-only");
    let root = root_for("sub-merge-target-only");
    let ws = git_workspace(&root);
    let id = "ws-sub-merge-target-only";
    let wt = ws
        .create_worktree(request_on(&repo, id, Some("develop")))
        .await
        .expect("create worktree");
    let backend_main = repo.root.join(SUB_BACKEND);
    let backend_wt = wt.worktree_path.join(SUB_BACKEND);
    let backend_before = repo.stdout_at(&backend_main, &["rev-parse", "develop"]);
    let super_before = repo.stdout(&["rev-parse", "develop"]);
    repo.write_at(&backend_main, "target-only.txt", "target only\n");
    let backend_target_new = repo.commit_at(&backend_main, "target only submodule file");

    let outcome = ws
        .merge_worktree(WorktreeMergeRequest {
            project_id: format!("project-{id}"),
            worktree_path: wt.worktree_path.clone(),
            merge_target_branch: "develop".to_owned(),
        })
        .await
        .expect("merge leaves untouched target-only submodule alone");
    assert_eq!(
        repo.stdout_at(&backend_main, &["rev-parse", "develop"]),
        backend_target_new,
        "external target branch advancement survives"
    );
    assert_eq!(
        repo.stdout_at(&backend_wt, &["rev-parse", "HEAD"]),
        backend_before,
        "untouched submodule worktree branch is not fast-forwarded"
    );
    assert!(
        !backend_wt.join("target-only.txt").exists(),
        "untouched submodule worktree does not receive unrelated target files"
    );
    assert_eq!(
        repo.stdout_at(&wt.worktree_path, &["status", "--porcelain"]),
        "",
        "parent worktree remains clean"
    );
    assert_eq!(
        repo.stdout_at(
            &wt.worktree_path,
            &["rev-parse", &format!("HEAD:{SUB_BACKEND}")]
        ),
        backend_before,
        "parent source branch gitlink stays at its recorded commit"
    );
    assert_eq!(
        repo.stdout(&["rev-parse", &format!("develop:{SUB_BACKEND}")]),
        backend_before,
        "parent target branch gitlink stays unchanged"
    );
    assert_eq!(
        repo.stdout(&["rev-parse", "develop"]),
        super_before,
        "no synthetic parent pointer commit is created"
    );
    assert_eq!(outcome.merged_commit_sha, super_before);
}

#[tokio::test]
async fn finish_leaves_target_only_submodule_and_parent_pointer_unchanged() {
    let repo = super_with_absorbed_submodules("sub-finish-target-only");
    let root = root_for("sub-finish-target-only");
    let ws = git_workspace(&root);
    let id = "ws-sub-finish-target-only";
    let wt = ws
        .create_worktree(request_on(&repo, id, Some("develop")))
        .await
        .expect("create worktree");
    let backend_main = repo.root.join(SUB_BACKEND);
    let backend_wt = wt.worktree_path.join(SUB_BACKEND);
    let backend_before = repo.stdout_at(&backend_main, &["rev-parse", "develop"]);
    let super_before = repo.stdout(&["rev-parse", "develop"]);
    repo.write_at(&backend_main, "target-only.txt", "target only\n");
    let backend_target_new = repo.commit_at(&backend_main, "target only submodule file");

    let outcome = ws
        .finish_worktree(WorktreeFinishRequest {
            project_id: format!("project-{id}"),
            worktree_path: wt.worktree_path.clone(),
            merge_target_branch: "develop".to_owned(),
            message: "braid: finish pointer only".to_owned(),
        })
        .await
        .expect("finish leaves untouched target-only submodule alone");
    assert_eq!(
        outcome.commit_sha, None,
        "untouched workspace creates no parent pointer commit"
    );
    assert_eq!(outcome.merged_commit_sha, super_before);
    assert_eq!(
        repo.stdout_at(&backend_main, &["rev-parse", "develop"]),
        backend_target_new,
        "external target branch advancement survives"
    );
    assert_eq!(
        repo.stdout_at(&backend_wt, &["rev-parse", "HEAD"]),
        backend_before,
        "untouched submodule worktree branch stays at its recorded commit"
    );
    assert!(
        !backend_wt.join("target-only.txt").exists(),
        "untouched submodule worktree does not receive unrelated target files"
    );
    assert_eq!(
        repo.stdout_at(&wt.worktree_path, &["status", "--porcelain"]),
        "",
        "parent worktree remains clean"
    );
    assert_eq!(
        repo.stdout_at(
            &wt.worktree_path,
            &["rev-parse", &format!("HEAD:{SUB_BACKEND}")]
        ),
        backend_before
    );
    assert_eq!(
        repo.stdout(&["rev-parse", &format!("develop:{SUB_BACKEND}")]),
        backend_before
    );
}

#[tokio::test]
async fn finish_clean_submodule_repo_returns_none_and_leaves_plain_clean_status() {
    let repo = super_with_nested_submodules("sub-finish-clean");
    let root = root_for("sub-finish-clean");
    let ws = git_workspace(&root);
    let id = "ws-sub-finish-clean";
    let wt = ws
        .create_worktree(request_on(&repo, id, Some("develop")))
        .await
        .expect("create worktree");
    let outcome = ws
        .finish_worktree(WorktreeFinishRequest {
            project_id: format!("project-{id}"),
            worktree_path: wt.worktree_path.clone(),
            merge_target_branch: "develop".to_owned(),
            message: "braid: clean finish".to_owned(),
        })
        .await
        .expect("clean finish succeeds");
    assert_eq!(
        outcome.commit_sha, None,
        "no parent commit for an unchanged submodule repo"
    );
    assert_eq!(
        repo.stdout_at(&wt.worktree_path, &["status", "--porcelain"]),
        ""
    );
    assert_eq!(
        repo.stdout_at(
            &wt.worktree_path.join(SUB_BACKEND),
            &["status", "--porcelain"]
        ),
        ""
    );
    assert!(repo.is_clean());
}

#[tokio::test]
async fn create_failed_add_restores_or_deletes_top_branch() {
    let repo = Repo::init("create-add-restore");
    repo.write("f.txt", "base\n");
    let old = repo.commit("base");
    repo.write("f.txt", "next\n");
    repo.commit("next");
    let root = root_for("create-add-restore");
    let ws = git_workspace(&root);
    let id = "ws-create-add-restore";
    let (branch, expected) = expected_worktree_path(&root, &repo, id);
    repo.git(&["branch", &branch, &old]);
    let expected_text = expected.to_string_lossy().into_owned();
    repo.git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        "stale-lock",
        &expected_text,
        "main",
    ]);
    repo.git(&["worktree", "lock", &expected_text]);
    std::fs::remove_dir_all(&expected).expect("remove registered worktree dir");

    let error = ws
        .create_worktree(request_on(&repo, id, Some("main")))
        .await
        .expect_err("locked missing registration fails worktree add");
    assert_eq!(error.code, ErrorCode::WorktreeConflict);
    assert_eq!(
        repo.stdout(&["rev-parse", &format!("refs/heads/{branch}")]),
        old,
        "moved existing top branch is restored"
    );
    assert!(!expected.exists());

    let id_new = "wz-create-add-restore";
    let (branch_new, expected_new) = expected_worktree_path(&root, &repo, id_new);
    let expected_new_text = expected_new.to_string_lossy().into_owned();
    repo.git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        "stale-lock-new",
        &expected_new_text,
        "main",
    ]);
    repo.git(&["worktree", "lock", &expected_new_text]);
    std::fs::remove_dir_all(&expected_new).expect("remove second registered worktree dir");
    ws.create_worktree(request_on(&repo, id_new, Some("main")))
        .await
        .expect_err("new branch add failure is surfaced");
    assert!(
        !branch_exists_at(&repo, &repo.root, &branch_new),
        "newly created top branch is not leaked after add failure"
    );
}

#[tokio::test]
async fn submodule_create_failed_add_restores_and_deletes_branches() {
    let repo = super_with_absorbed_submodules("sub-create-add-restore");
    let root = root_for("sub-create-add-restore");
    let ws = git_workspace(&root);
    let id = "ws-sub-create-add-restore";
    let (branch, expected_parent) = expected_worktree_path(&root, &repo, id);
    let backend_main = repo.root.join(SUB_BACKEND);
    let backend_old = repo.stdout_at(&backend_main, &["rev-parse", "develop"]);
    repo.git_at(&backend_main, &["branch", &branch, &backend_old]);
    repo.write_at(&backend_main, "a.txt", "backend advanced\n");
    repo.commit_at(&backend_main, "advance backend develop");
    let expected_sub = expected_parent.join(SUB_BACKEND);
    let expected_sub_text = expected_sub.to_string_lossy().into_owned();
    repo.git_at(
        &backend_main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "stale-lock",
            &expected_sub_text,
            "develop",
        ],
    );
    repo.git_at(&backend_main, &["worktree", "lock", &expected_sub_text]);
    std::fs::remove_dir_all(&expected_parent).expect("remove parent dir");

    let error = ws
        .create_worktree(request_on(&repo, id, Some("develop")))
        .await
        .expect_err("submodule add failure is surfaced");
    assert_eq!(error.code, ErrorCode::WorktreeConflict);
    assert_eq!(
        repo.stdout_at(
            &backend_main,
            &["rev-parse", &format!("refs/heads/{branch}")]
        ),
        backend_old,
        "submodule branch moved by the failed add is restored"
    );
    for dir in [&repo.root, &repo.root.join(SUB_FRONTEND)] {
        assert!(
            !branch_exists_at(&repo, dir, &branch),
            "no thread branch is leaked on a failed submodule create: {}",
            dir.display()
        );
    }
    assert!(!expected_parent.exists());
    assert!(!expected_sub.exists());
}

#[tokio::test]
async fn reopen_failed_add_deletes_new_top_branch() {
    let repo = Repo::init("reopen-add-delete-branch");
    repo.write("f.txt", "base\n");
    repo.commit("base");
    let root = root_for("reopen-add-delete-branch");
    let ws = git_workspace(&root);
    let id = "ws-reopen-add-delete-branch";
    let wt = checkout(&ws, &repo, id).await;
    ws.remove_worktree(&format!("project-{id}"), &wt.worktree_path, false)
        .await
        .expect("remove clean worktree");
    repo.git(&["branch", "-D", &wt.branch_name]);
    let path_text = wt.worktree_path.to_string_lossy().into_owned();
    repo.git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        "stale-lock",
        &path_text,
        "main",
    ]);
    repo.git(&["worktree", "lock", &path_text]);
    std::fs::remove_dir_all(&wt.worktree_path).expect("remove parent dir");

    let error = ws
        .reopen_worktree(reopen_request(&repo, &wt, id))
        .await
        .expect_err("reopen add failure is surfaced");
    assert_eq!(error.code, ErrorCode::WorktreeConflict);
    assert!(!wt.worktree_path.exists());
    assert!(
        !branch_exists_at(&repo, &repo.root, &wt.branch_name),
        "new branch created by failed reopen add is deleted"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn reopen_lock_failure_removes_worktree_and_deletes_new_branch() {
    use std::os::unix::fs::PermissionsExt;

    let repo = Repo::init("reopen-lock-failure-new");
    repo.write("f.txt", "base\n");
    repo.commit("base");
    let root = root_for("reopen-lock-failure-new");
    let ws = git_workspace(&root);
    let id = "ws-reopen-lock-failure-new";
    let wt = checkout(&ws, &repo, id).await;
    ws.remove_worktree(&format!("project-{id}"), &wt.worktree_path, false)
        .await
        .expect("remove clean worktree");
    repo.git(&["branch", "-D", &wt.branch_name]);
    let hook = repo.root.join(".git/hooks/post-checkout");
    std::fs::create_dir_all(hook.parent().expect("hooks dir")).expect("create hooks dir");
    std::fs::write(
        &hook,
        "#!/bin/sh\ngd=$(git rev-parse --git-dir)\nmkdir -p \"$gd/locked\" 2>/dev/null || true\n",
    )
    .expect("write hook");
    let mut permissions = std::fs::metadata(&hook)
        .expect("hook metadata")
        .permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&hook, permissions).expect("make hook executable");

    ws.reopen_worktree(reopen_request(&repo, &wt, id))
        .await
        .expect_err("lock failure is surfaced");
    assert!(
        !wt.worktree_path.exists(),
        "worktree directory is removed after lock failure"
    );
    assert!(
        !branch_exists_at(&repo, &repo.root, &wt.branch_name),
        "newly created branch is deleted after lock failure"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn reopen_lock_failure_keeps_existing_branch() {
    use std::os::unix::fs::PermissionsExt;

    let repo = Repo::init("reopen-lock-failure-existing");
    repo.write("f.txt", "base\n");
    repo.commit("base");
    let root = root_for("reopen-lock-failure-existing");
    let ws = git_workspace(&root);
    let id = "ws-reopen-lock-failure-existing";
    let wt = checkout(&ws, &repo, id).await;
    let branch_head = repo.stdout_at(&wt.worktree_path, &["rev-parse", "HEAD"]);
    ws.remove_worktree(&format!("project-{id}"), &wt.worktree_path, false)
        .await
        .expect("remove clean worktree");
    let hook = repo.root.join(".git/hooks/post-checkout");
    std::fs::create_dir_all(hook.parent().expect("hooks dir")).expect("create hooks dir");
    std::fs::write(
        &hook,
        "#!/bin/sh\ngd=$(git rev-parse --git-dir)\nmkdir -p \"$gd/locked\" 2>/dev/null || true\n",
    )
    .expect("write hook");
    let mut permissions = std::fs::metadata(&hook)
        .expect("hook metadata")
        .permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&hook, permissions).expect("make hook executable");

    ws.reopen_worktree(reopen_request(&repo, &wt, id))
        .await
        .expect_err("lock failure is surfaced");
    assert!(!wt.worktree_path.exists());
    assert!(
        branch_exists_at(&repo, &repo.root, &wt.branch_name),
        "existing branch is kept after lock failure"
    );
    assert_eq!(
        repo.stdout(&["rev-parse", &wt.branch_name]),
        branch_head,
        "existing branch is not moved"
    );
}

#[tokio::test]
async fn remove_refuses_foreign_content_at_submodule_paths_without_force() {
    let repo = super_with_absorbed_submodules("sub-remove-foreign");
    let root = root_for("sub-remove-foreign");
    let ws = git_workspace(&root);
    let id = "ws-sub-remove-foreign";
    let wt = ws
        .create_worktree(request_on(&repo, id, Some("develop")))
        .await
        .expect("create worktree");
    let backend_main = repo.root.join(SUB_BACKEND);
    let frontend_main = repo.root.join(SUB_FRONTEND);
    let backend_wt = wt.worktree_path.join(SUB_BACKEND);
    let frontend_wt = wt.worktree_path.join(SUB_FRONTEND);
    for (sub_main, sub_wt) in [(&backend_main, &backend_wt), (&frontend_main, &frontend_wt)] {
        let sub_wt_text = sub_wt.to_string_lossy().into_owned();
        repo.git_at(sub_main, &["worktree", "unlock", &sub_wt_text]);
        repo.git_at(sub_main, &["worktree", "remove", &sub_wt_text]);
    }
    repo.write_at(&backend_wt, "foreign.txt", "untracked foreign content\n");
    repo.write_at(&frontend_wt, "foreign.txt", "foreign checkout\n");
    repo.git_at(&frontend_wt, &["init", "-q"]);

    assert_port_error(
        ws.remove_worktree(&format!("project-{id}"), &wt.worktree_path, false)
            .await,
        ErrorCode::DirtyWorktree,
    );
    assert_eq!(
        std::fs::read_to_string(backend_wt.join("foreign.txt")).expect("foreign content survives"),
        "untracked foreign content\n"
    );
    assert_eq!(
        std::fs::read_to_string(frontend_wt.join("foreign.txt"))
            .expect("foreign checkout survives"),
        "foreign checkout\n"
    );
    assert!(
        frontend_wt.join(".git").exists(),
        "foreign Git checkout is not deleted by an unforced removal"
    );
    assert!(wt.worktree_path.exists());
}

#[tokio::test]
async fn create_starts_submodule_at_recorded_gitlink_even_with_tag_named_base() {
    let repo = super_with_nested_submodules("sub-base-tag");
    let backend_main = repo.root.join(SUB_BACKEND);
    let old_develop = repo.stdout_at(&backend_main, &["rev-parse", "develop"]);
    repo.git_at(&backend_main, &["checkout", "-q", "-b", "main"]);
    repo.write_at(&backend_main, "a.txt", "main base\n");
    let main_head = repo.commit_at(&backend_main, "main base");
    repo.git_at(&backend_main, &["branch", "-D", "develop"]);
    repo.git_at(&backend_main, &["tag", "develop", &old_develop]);
    let root = root_for("sub-base-tag");
    let ws = git_workspace(&root);
    let id = "ws-sub-base-tag";

    let wt = ws
        .create_worktree(request_on(&repo, id, Some("develop")))
        .await
        .expect("create worktree with tag-named parent base");
    let backend_wt = wt.worktree_path.join(SUB_BACKEND);
    assert_eq!(
        repo.stdout_at(&backend_wt, &["rev-parse", "HEAD"]),
        old_develop,
        "submodule worktree starts at the parent-recorded gitlink commit"
    );
    assert_ne!(
        repo.stdout_at(&backend_wt, &["rev-parse", "HEAD"]),
        main_head,
        "submodule worktree is not moved to the local branch head"
    );
    assert_eq!(
        repo.stdout_at(&backend_wt, &["symbolic-ref", "--short", "HEAD"]),
        wt.branch_name
    );
    assert_eq!(
        repo.stdout_at(&wt.worktree_path, &["status", "--porcelain"]),
        "",
        "new worktree is clean against the recorded gitlink"
    );
}

#[tokio::test]
async fn reopen_submodule_reconcile_failure_cleans_new_parent_branch_and_worktree() {
    let repo = super_with_absorbed_submodules("sub-reopen-reconcile-fail");
    let root = root_for("sub-reopen-reconcile-fail");
    let ws = git_workspace(&root);
    let id = "ws-sub-reopen-reconcile-fail";
    let wt = ws
        .create_worktree(request_on(&repo, id, Some("develop")))
        .await
        .expect("create worktree");
    ws.remove_worktree(&format!("project-{id}"), &wt.worktree_path, false)
        .await
        .expect("remove clean worktree");
    repo.git(&["branch", "-D", &wt.branch_name]);
    let backend_main = repo.root.join(SUB_BACKEND);
    let frontend_main = repo.root.join(SUB_FRONTEND);
    repo.git_at(
        &frontend_main,
        &["checkout", "-q", "--orphan", "detached-only"],
    );
    repo.write_at(&frontend_main, "b.txt", "detached only\n");
    repo.commit_at(&frontend_main, "detached only");
    repo.git_at(&frontend_main, &["branch", "-D", "develop"]);
    repo.git_at(&frontend_main, &["branch", "-D", &wt.branch_name]);
    repo.git_at(&frontend_main, &["remote", "remove", "origin"]);
    repo.git_at(
        &frontend_main,
        &["reflog", "expire", "--expire=now", "--all"],
    );
    repo.git_at(&frontend_main, &["gc", "--prune=now", "-q"]);
    let backend_branch_head = repo.stdout_at(
        &backend_main,
        &["rev-parse", &format!("refs/heads/{}", wt.branch_name)],
    );

    let error = ws
        .reopen_worktree(reopen_request_with_base(&repo, &wt, id, Some("develop")))
        .await
        .expect_err("submodule reconcile failure is surfaced");
    assert_eq!(error.code, ErrorCode::ValidationFailed);
    assert!(!wt.worktree_path.exists(), "new parent worktree is removed");
    assert!(
        !branch_exists_at(&repo, &repo.root, &wt.branch_name),
        "newly created parent branch is deleted when submodule reconcile fails"
    );
    assert!(
        !worktree_listed(&repo, &backend_main, &wt.worktree_path.join(SUB_BACKEND)),
        "submodule worktree created earlier in reconcile is rolled back"
    );
    assert_eq!(
        repo.stdout_at(
            &backend_main,
            &["rev-parse", &format!("refs/heads/{}", wt.branch_name)]
        ),
        backend_branch_head,
        "existing submodule branch survives reconcile rollback"
    );
}

// Worktree bootstrap copies gitignored entries independently and symlinks shared directories.
#[cfg(unix)]
#[tokio::test]
async fn worktree_bootstrap_copies_links_and_skips_with_reasons() {
    let repo = Repo::init("bootstrap");
    repo.write(
        ".gitignore",
        "ignored.txt\nignored-dir/\nshared/\n.env\nescape-link\n",
    );
    repo.write("tracked.txt", "tracked\n");
    repo.commit("base");
    repo.write("ignored.txt", "primary-secret\n");
    repo.write("ignored-dir/a.txt", "a\n");
    repo.write("shared/s.txt", "shared\n");
    repo.write(".env", "PRIMARY=1\n");
    repo.write("not-ignored.txt", "plain\n");
    let outside = tempfile::tempdir().expect("outside dir");
    std::fs::write(outside.path().join("victim.txt"), "outside").expect("victim");
    std::os::unix::fs::symlink(outside.path(), repo.root.join("escape-link"))
        .expect("escaping symlink");
    let root = root_for("bootstrap");
    let ws = git_workspace(&root);
    let wt = checkout(&ws, &repo, "ws-bootstrap").await;
    std::fs::write(wt.worktree_path.join(".env"), "WORKTREE=1\n").expect("existing destination");

    let outcome = ws
        .materialize_worktree_bootstrap(WorktreeBootstrapRequest {
            project_id: "project-ws-bootstrap".to_owned(),
            repository_root: repo.root.clone(),
            worktree_path: wt.worktree_path.clone(),
            copy: vec![
                "ignored.txt".to_owned(),
                "ignored-dir".to_owned(),
                ".env".to_owned(),
                "tracked.txt".to_owned(),
                "not-ignored.txt".to_owned(),
                "missing.txt".to_owned(),
                "escape-link".to_owned(),
                "../outside".to_owned(),
            ],
            shared_directories: vec!["shared".to_owned(), "tracked.txt".to_owned()],
        })
        .await
        .expect("bootstrap runs");

    assert_eq!(outcome.copied, vec!["ignored.txt", "ignored-dir"]);
    assert_eq!(outcome.linked, vec!["shared"]);
    assert_eq!(
        std::fs::read_to_string(wt.worktree_path.join("ignored-dir/a.txt")).expect("copied dir"),
        "a\n"
    );
    assert_eq!(
        std::fs::read_to_string(wt.worktree_path.join(".env")).expect("preserved destination"),
        "WORKTREE=1\n",
        "an existing destination must be preserved"
    );
    let reason_for = |path: &str| {
        outcome
            .skipped
            .iter()
            .find(|skip| skip.path == path)
            .map(|skip| skip.reason.clone())
            .unwrap_or_default()
    };
    assert!(
        reason_for(".env").contains("already exists"),
        "{:?}",
        outcome.skipped
    );
    assert!(
        reason_for("tracked.txt").contains("tracked"),
        "{:?}",
        outcome.skipped
    );
    assert!(
        reason_for("not-ignored.txt").contains("gitignored"),
        "{:?}",
        outcome.skipped
    );
    assert!(
        reason_for("missing.txt").contains("does not exist"),
        "{:?}",
        outcome.skipped
    );
    assert!(
        reason_for("escape-link").contains("escapes"),
        "{:?}",
        outcome.skipped
    );
    assert!(
        reason_for("shared").is_empty(),
        "one shared entry is linked: {:?}",
        outcome.skipped
    );

    let shared_link = wt.worktree_path.join("shared");
    let metadata = std::fs::symlink_metadata(&shared_link).expect("shared link");
    assert!(
        metadata.file_type().is_symlink(),
        "shared entry is a symlink"
    );
    assert_eq!(
        std::fs::canonicalize(&shared_link).expect("canonical link"),
        std::fs::canonicalize(repo.root.join("shared")).expect("canonical source")
    );
    std::fs::write(repo.root.join("shared/new.txt"), "new\n").expect("new shared file");
    assert!(
        shared_link.join("new.txt").exists(),
        "the shared symlink reads the primary checkout"
    );

    // Independent copy: changing the primary file does not change the worktree copy.
    std::fs::write(repo.root.join("ignored.txt"), "changed-primary\n").expect("modify primary");
    assert_eq!(
        std::fs::read_to_string(wt.worktree_path.join("ignored.txt")).expect("copied file"),
        "primary-secret\n",
        "copied entries must be independent of the primary checkout"
    );
}

#[tokio::test]
async fn rename_worktree_moves_branch_directory_and_lock_with_collision_suffix() {
    let repo = Repo::init("rename");
    repo.write("f.txt", "base\n");
    repo.commit("base");
    let root = root_for("rename");
    let ws = git_workspace(&root);

    let first = checkout(&ws, &repo, "ws-rename-a").await;
    let renamed = ws
        .rename_worktree(braid_core::ports::WorktreeRenameRequest {
            project_id: "project-ws-rename-a".to_owned(),
            workspace_id: "ws-rename-a".to_owned(),
            repository_root: repo.root.clone(),
            worktree_path: first.worktree_path.clone(),
            branch_name: first.branch_name.clone(),
            proposed_branch: "fix/login-bug".to_owned(),
        })
        .await
        .expect("rename worktree");
    assert_eq!(renamed.branch_name, "fix/login-bug");
    assert_eq!(
        renamed
            .worktree_path
            .file_name()
            .and_then(|name| name.to_str()),
        Some("fix-login-bug")
    );
    assert!(!first.worktree_path.exists());
    assert!(renamed.worktree_path.join("f.txt").is_file());
    assert_eq!(
        repo.stdout_at(&renamed.worktree_path, &["symbolic-ref", "--short", "HEAD"]),
        "fix/login-bug"
    );
    let listing = repo.stdout(&["worktree", "list", "--porcelain"]);
    let renamed_block = listing
        .split("\n\n")
        .find(|block| block.contains("fix-login-bug"))
        .expect("renamed worktree listed");
    assert!(
        renamed_block.lines().any(|line| line.starts_with("locked")),
        "renamed checkout stays locked: {renamed_block}"
    );

    let second = checkout(&ws, &repo, "ws-rename-b").await;
    let collided = ws
        .rename_worktree(braid_core::ports::WorktreeRenameRequest {
            project_id: "project-ws-rename-b".to_owned(),
            workspace_id: "ws-rename-b".to_owned(),
            repository_root: repo.root.clone(),
            worktree_path: second.worktree_path.clone(),
            branch_name: second.branch_name.clone(),
            proposed_branch: "fix/login-bug".to_owned(),
        })
        .await
        .expect("rename collided worktree");
    assert_eq!(collided.branch_name, "fix/login-bug-2");
    assert_eq!(
        collided
            .worktree_path
            .file_name()
            .and_then(|name| name.to_str()),
        Some("fix-login-bug-2")
    );
}

#[tokio::test]
async fn rename_worktree_moves_submodule_worktrees_branches_and_locks() {
    let repo = super_with_absorbed_submodules("sub-rename-absorbed");
    let root = root_for("sub-rename-absorbed");
    let ws = git_workspace(&root);
    let id = "ws-sub-rename-absorbed";
    let wt = ws
        .create_worktree(request_on(&repo, id, Some("develop")))
        .await
        .expect("create worktree with absorbed submodules");
    let old_branch = wt.branch_name.clone();
    let old_parent = wt.worktree_path.clone();
    let backend_main = repo.root.join(SUB_BACKEND);
    let frontend_main = repo.root.join(SUB_FRONTEND);
    let backend_head = repo.stdout_at(&backend_main, &["rev-parse", &old_branch]);
    let frontend_head = repo.stdout_at(&frontend_main, &["rev-parse", &old_branch]);
    repo.write_at(&old_parent, "top.txt", "parent edit before rename\n");
    repo.write_at(
        &old_parent.join(SUB_BACKEND),
        "a.txt",
        "sub edit before rename\n",
    );

    let renamed = ws
        .rename_worktree(braid_core::ports::WorktreeRenameRequest {
            project_id: format!("project-{id}"),
            workspace_id: id.to_owned(),
            repository_root: repo.root.clone(),
            worktree_path: old_parent.clone(),
            branch_name: old_branch.clone(),
            proposed_branch: "fix/submodules".to_owned(),
        })
        .await
        .expect("rename worktree with submodules");

    assert_eq!(renamed.branch_name, "fix/submodules");
    assert_eq!(
        renamed
            .worktree_path
            .file_name()
            .and_then(|name| name.to_str()),
        Some("fix-submodules")
    );
    assert_eq!(
        renamed.worktree_path.parent(),
        old_parent.parent(),
        "the renamed worktree stays in the same repository directory"
    );
    assert!(!old_parent.exists(), "old parent worktree path is gone");
    assert_eq!(
        repo.stdout_at(&renamed.worktree_path, &["symbolic-ref", "--short", "HEAD"]),
        "fix/submodules"
    );
    assert_eq!(
        std::fs::read_to_string(renamed.worktree_path.join("top.txt")).expect("parent content"),
        "parent edit before rename\n",
        "parent working-tree edits survive the move"
    );
    assert!(!local_branch_present(&repo, &repo.root, &old_branch));
    assert!(local_branch_present(&repo, &repo.root, "fix/submodules"));
    assert!(!worktree_listed(&repo, &repo.root, &old_parent));
    assert!(worktree_listed(&repo, &repo.root, &renamed.worktree_path));
    assert!(worktree_lock_matches(
        &repo,
        &repo.root,
        &renamed.worktree_path,
        id
    ));

    for (path, main, head, file, content) in [
        (
            SUB_BACKEND,
            &backend_main,
            backend_head,
            "a.txt",
            "sub edit before rename\n",
        ),
        (
            SUB_FRONTEND,
            &frontend_main,
            frontend_head,
            "b.txt",
            "base\n",
        ),
    ] {
        let old_sub = old_parent.join(path);
        let new_sub = renamed.worktree_path.join(path);
        assert!(!old_sub.exists(), "{path} old worktree path is gone");
        assert!(
            new_sub.join(".git").exists(),
            "{path} moved worktree exists"
        );
        assert_eq!(
            std::fs::read_to_string(new_sub.join(file)).expect("submodule content"),
            content,
            "{path} working-tree content survives the move"
        );
        assert_eq!(
            repo.stdout_at(&new_sub, &["symbolic-ref", "--short", "HEAD"]),
            "fix/submodules",
            "{path} worktree is on the renamed branch"
        );
        assert!(
            !local_branch_present(&repo, main, &old_branch),
            "{path} old branch is gone"
        );
        assert!(
            local_branch_present(&repo, main, "fix/submodules"),
            "{path} new branch exists"
        );
        assert_eq!(
            repo.stdout_at(main, &["rev-parse", "fix/submodules"]),
            head,
            "{path} branch rename keeps the branch head"
        );
        assert!(
            !worktree_listed(&repo, main, &old_sub),
            "{path} old worktree registration is gone"
        );
        assert!(
            worktree_listed(&repo, main, &new_sub),
            "{path} worktree registration points at the new path"
        );
        assert!(
            worktree_lock_matches(&repo, main, &new_sub, id),
            "{path} moved worktree is locked for the workspace"
        );
    }
}

#[tokio::test]
async fn rename_worktree_suffixes_branches_and_directory_when_only_submodule_collides() {
    let repo = super_with_absorbed_submodules("sub-rename-collision");
    let root = root_for("sub-rename-collision");
    let ws = git_workspace(&root);
    let id = "ws-sub-rename-collision";
    let wt = ws
        .create_worktree(request_on(&repo, id, Some("develop")))
        .await
        .expect("create worktree with absorbed submodules");
    let old_branch = wt.branch_name.clone();
    let old_parent = wt.worktree_path.clone();
    let backend_main = repo.root.join(SUB_BACKEND);
    let frontend_main = repo.root.join(SUB_FRONTEND);
    repo.git_at(&backend_main, &["branch", "fix/collide", "develop"]);
    assert!(!local_branch_present(&repo, &repo.root, "fix/collide"));
    assert!(!local_branch_present(&repo, &frontend_main, "fix/collide"));

    let renamed = ws
        .rename_worktree(braid_core::ports::WorktreeRenameRequest {
            project_id: format!("project-{id}"),
            workspace_id: id.to_owned(),
            repository_root: repo.root.clone(),
            worktree_path: old_parent.clone(),
            branch_name: old_branch.clone(),
            proposed_branch: "fix/collide".to_owned(),
        })
        .await
        .expect("rename worktree when only a submodule branch collides");

    assert_eq!(renamed.branch_name, "fix/collide-2");
    assert_eq!(
        renamed
            .worktree_path
            .file_name()
            .and_then(|name| name.to_str()),
        Some("fix-collide-2")
    );
    assert!(!old_parent.exists());
    assert_eq!(
        repo.stdout_at(&renamed.worktree_path, &["symbolic-ref", "--short", "HEAD"]),
        "fix/collide-2"
    );
    assert!(!local_branch_present(&repo, &repo.root, &old_branch));
    assert!(local_branch_present(&repo, &repo.root, "fix/collide-2"));
    assert!(!local_branch_present(&repo, &repo.root, "fix/collide"));
    assert!(worktree_listed(&repo, &repo.root, &renamed.worktree_path));
    assert!(worktree_lock_matches(
        &repo,
        &repo.root,
        &renamed.worktree_path,
        id
    ));

    assert!(
        local_branch_present(&repo, &backend_main, "fix/collide"),
        "the unrelated submodule branch survives"
    );
    for (path, main) in [(SUB_BACKEND, &backend_main), (SUB_FRONTEND, &frontend_main)] {
        let old_sub = old_parent.join(path);
        let new_sub = renamed.worktree_path.join(path);
        assert!(!old_sub.exists(), "{path} old worktree path is gone");
        assert!(
            new_sub.join(".git").exists(),
            "{path} moved worktree exists"
        );
        assert_eq!(
            repo.stdout_at(&new_sub, &["symbolic-ref", "--short", "HEAD"]),
            "fix/collide-2",
            "{path} worktree takes the shared collision suffix"
        );
        assert!(
            !local_branch_present(&repo, main, &old_branch),
            "{path} old branch is gone"
        );
        assert!(
            local_branch_present(&repo, main, "fix/collide-2"),
            "{path} submodule branch takes the shared collision suffix"
        );
        assert!(
            !worktree_listed(&repo, main, &old_sub),
            "{path} old worktree registration is gone"
        );
        assert!(
            worktree_listed(&repo, main, &new_sub),
            "{path} worktree registration points at the new path"
        );
        assert!(
            worktree_lock_matches(&repo, main, &new_sub, id),
            "{path} moved worktree is locked for the workspace"
        );
    }
}

#[tokio::test]
async fn rename_worktree_moves_recursive_submodule_worktrees() {
    let repo = super_with_recursive_submodule("sub-rename-recursive");
    let root = root_for("sub-rename-recursive");
    let ws = git_workspace(&root);
    let id = "ws-sub-rename-recursive";
    let wt = ws
        .create_worktree(request_on(&repo, id, Some("main")))
        .await
        .expect("create worktree with recursive submodule");
    let old_branch = wt.branch_name.clone();
    let old_parent = wt.worktree_path.clone();
    let top_main = repo.root.join(RECURSIVE_TOP);
    let nested_main = repo.root.join(RECURSIVE_NESTED);
    let top_head = repo.stdout_at(&top_main, &["rev-parse", &old_branch]);
    let nested_head = repo.stdout_at(&nested_main, &["rev-parse", &old_branch]);
    repo.write_at(
        &old_parent.join(RECURSIVE_NESTED),
        "n.txt",
        "nested edit before rename\n",
    );

    let renamed = ws
        .rename_worktree(braid_core::ports::WorktreeRenameRequest {
            project_id: format!("project-{id}"),
            workspace_id: id.to_owned(),
            repository_root: repo.root.clone(),
            worktree_path: old_parent.clone(),
            branch_name: old_branch.clone(),
            proposed_branch: "feature/nested-rename".to_owned(),
        })
        .await
        .expect("rename worktree with recursive submodule");

    assert_eq!(renamed.branch_name, "feature/nested-rename");
    assert_eq!(
        renamed
            .worktree_path
            .file_name()
            .and_then(|name| name.to_str()),
        Some("feature-nested-rename")
    );
    assert!(!old_parent.exists(), "old parent worktree path is gone");
    assert_eq!(
        repo.stdout_at(&renamed.worktree_path, &["symbolic-ref", "--short", "HEAD"]),
        "feature/nested-rename"
    );
    assert!(!local_branch_present(&repo, &repo.root, &old_branch));
    assert!(local_branch_present(
        &repo,
        &repo.root,
        "feature/nested-rename"
    ));
    assert!(worktree_lock_matches(
        &repo,
        &repo.root,
        &renamed.worktree_path,
        id
    ));

    for (path, main, head, file, content) in [
        (RECURSIVE_TOP, &top_main, top_head, "t.txt", "top\n"),
        (
            RECURSIVE_NESTED,
            &nested_main,
            nested_head,
            "n.txt",
            "nested edit before rename\n",
        ),
    ] {
        let old_sub = old_parent.join(path);
        let new_sub = renamed.worktree_path.join(path);
        assert!(!old_sub.exists(), "{path} old worktree path is gone");
        assert!(
            new_sub.join(".git").exists(),
            "{path} moved worktree exists"
        );
        assert_eq!(
            std::fs::read_to_string(new_sub.join(file)).expect("submodule content"),
            content,
            "{path} working-tree content survives the move"
        );
        assert_eq!(
            repo.stdout_at(&new_sub, &["symbolic-ref", "--short", "HEAD"]),
            "feature/nested-rename",
            "{path} worktree is on the renamed branch"
        );
        assert!(
            !local_branch_present(&repo, main, &old_branch),
            "{path} old branch is gone"
        );
        assert!(
            local_branch_present(&repo, main, "feature/nested-rename"),
            "{path} new branch exists"
        );
        assert_eq!(
            repo.stdout_at(main, &["rev-parse", "feature/nested-rename"]),
            head,
            "{path} branch rename keeps the branch head"
        );
        assert!(
            !worktree_listed(&repo, main, &old_sub),
            "{path} old worktree registration is gone"
        );
        assert!(
            worktree_listed(&repo, main, &new_sub),
            "{path} worktree registration points at the new path"
        );
        assert!(
            worktree_lock_matches(&repo, main, &new_sub, id),
            "{path} moved worktree is locked for the workspace"
        );
    }
}

#[tokio::test]
async fn rename_worktree_refuses_foreign_checkout_at_submodule_path_without_mutation() {
    let repo = super_with_absorbed_submodules("sub-rename-foreign");
    let root = root_for("sub-rename-foreign");
    let ws = git_workspace(&root);
    let id = "ws-sub-rename-foreign";
    let wt = ws
        .create_worktree(request_on(&repo, id, Some("develop")))
        .await
        .expect("create worktree with absorbed submodules");
    let old_branch = wt.branch_name.clone();
    let old_parent = wt.worktree_path.clone();
    let backend_main = repo.root.join(SUB_BACKEND);
    let frontend_main = repo.root.join(SUB_FRONTEND);
    let backend_wt = old_parent.join(SUB_BACKEND);
    let frontend_wt = old_parent.join(SUB_FRONTEND);

    // Replace the linked backend submodule worktree with a populated foreign checkout.
    let backend_wt_text = backend_wt.to_string_lossy().into_owned();
    repo.git_at(&backend_main, &["worktree", "unlock", &backend_wt_text]);
    repo.git_at(&backend_main, &["worktree", "remove", &backend_wt_text]);
    repo.git_at(
        &old_parent,
        &[
            "clone",
            "-q",
            backend_main.to_str().expect("utf8 backend main path"),
            SUB_BACKEND,
        ],
    );
    repo.git_at(&backend_wt, &["config", "commit.gpgsign", "false"]);
    repo.write_at(&backend_wt, "a.txt", "foreign branch edit\n");
    repo.commit_at(&backend_wt, "foreign checkout commit");
    repo.write_at(&old_parent, "top.txt", "parent edit before refusal\n");

    let error = ws
        .rename_worktree(braid_core::ports::WorktreeRenameRequest {
            project_id: format!("project-{id}"),
            workspace_id: id.to_owned(),
            repository_root: repo.root.clone(),
            worktree_path: old_parent.clone(),
            branch_name: old_branch.clone(),
            proposed_branch: "fix/rename-foreign".to_owned(),
        })
        .await
        .expect_err("foreign checkout at a submodule path blocks rename");
    assert_eq!(error.code, ErrorCode::WorktreeConflict);
    assert!(
        error.message.contains(SUB_BACKEND),
        "conflict names the submodule path: {}",
        error.message
    );
    assert!(old_parent.exists(), "parent checkout is not moved");
    assert_eq!(
        repo.stdout_at(&old_parent, &["symbolic-ref", "--short", "HEAD"]),
        old_branch,
        "parent branch is unchanged"
    );
    assert_eq!(
        std::fs::read_to_string(old_parent.join("top.txt")).expect("parent content"),
        "parent edit before refusal\n"
    );
    assert!(local_branch_present(&repo, &repo.root, &old_branch));
    assert!(!local_branch_present(
        &repo,
        &repo.root,
        "fix/rename-foreign"
    ));
    assert!(worktree_listed(&repo, &repo.root, &old_parent));
    assert!(worktree_lock_matches(&repo, &repo.root, &old_parent, id));

    assert_eq!(
        std::fs::read_to_string(backend_wt.join("a.txt")).expect("foreign checkout content"),
        "foreign branch edit\n",
        "the foreign checkout is left untouched"
    );
    assert!(
        frontend_wt.join(".git").exists(),
        "the linked frontend submodule worktree was not staged or moved"
    );
    assert!(worktree_listed(&repo, &frontend_main, &frontend_wt));
    assert!(worktree_lock_matches(
        &repo,
        &frontend_main,
        &frontend_wt,
        id
    ));
    assert!(local_branch_present(&repo, &frontend_main, &old_branch));
    assert!(!local_branch_present(
        &repo,
        &frontend_main,
        "fix/rename-foreign"
    ));

    let entries: Vec<String> = std::fs::read_dir(old_parent.parent().expect("worktree parent"))
        .expect("list worktree root")
        .map(|entry| {
            entry
                .expect("worktree root entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_eq!(
        entries,
        vec![
            old_parent
                .file_name()
                .expect("worktree directory name")
                .to_string_lossy()
                .into_owned()
        ],
        "no renamed worktree or staging directory is left behind"
    );
}

#[tokio::test]
async fn rename_worktree_skips_missing_and_empty_submodule_paths() {
    let repo = super_with_absorbed_submodules("sub-rename-missing");
    let root = root_for("sub-rename-missing");
    let ws = git_workspace(&root);
    let id = "ws-sub-rename-missing";
    let wt = ws
        .create_worktree(request_on(&repo, id, Some("develop")))
        .await
        .expect("create worktree with absorbed submodules");
    let old_branch = wt.branch_name.clone();
    let old_parent = wt.worktree_path.clone();
    let backend_main = repo.root.join(SUB_BACKEND);
    let frontend_main = repo.root.join(SUB_FRONTEND);
    let backend_wt = old_parent.join(SUB_BACKEND);
    let frontend_wt = old_parent.join(SUB_FRONTEND);

    // Leave the backend path missing and the frontend path an empty placeholder directory.
    let backend_wt_text = backend_wt.to_string_lossy().into_owned();
    repo.git_at(&backend_main, &["worktree", "unlock", &backend_wt_text]);
    repo.git_at(&backend_main, &["worktree", "remove", &backend_wt_text]);
    let frontend_wt_text = frontend_wt.to_string_lossy().into_owned();
    repo.git_at(&frontend_main, &["worktree", "unlock", &frontend_wt_text]);
    repo.git_at(&frontend_main, &["worktree", "remove", &frontend_wt_text]);
    std::fs::create_dir_all(&frontend_wt).expect("create empty placeholder directory");

    let renamed = ws
        .rename_worktree(braid_core::ports::WorktreeRenameRequest {
            project_id: format!("project-{id}"),
            workspace_id: id.to_owned(),
            repository_root: repo.root.clone(),
            worktree_path: old_parent.clone(),
            branch_name: old_branch.clone(),
            proposed_branch: "fix/rename-skip".to_owned(),
        })
        .await
        .expect("rename skips missing and empty submodule paths");

    assert_eq!(renamed.branch_name, "fix/rename-skip");
    assert!(!old_parent.exists(), "old parent worktree path is gone");
    assert_eq!(
        repo.stdout_at(&renamed.worktree_path, &["symbolic-ref", "--short", "HEAD"]),
        "fix/rename-skip"
    );
    assert!(!local_branch_present(&repo, &repo.root, &old_branch));
    assert!(local_branch_present(&repo, &repo.root, "fix/rename-skip"));
    assert!(worktree_listed(&repo, &repo.root, &renamed.worktree_path));
    assert!(worktree_lock_matches(
        &repo,
        &repo.root,
        &renamed.worktree_path,
        id
    ));
    assert!(!renamed.worktree_path.join(SUB_BACKEND).exists());
    assert!(
        !renamed
            .worktree_path
            .join(SUB_FRONTEND)
            .join(".git")
            .exists(),
        "empty placeholder is not promoted into a submodule worktree"
    );
    let entries: Vec<String> = std::fs::read_dir(old_parent.parent().expect("worktree parent"))
        .expect("list worktree root")
        .map(|entry| {
            entry
                .expect("worktree root entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_eq!(
        entries,
        vec![
            renamed
                .worktree_path
                .file_name()
                .expect("worktree directory name")
                .to_string_lossy()
                .into_owned()
        ],
        "no staging directory is left behind after success"
    );
}
