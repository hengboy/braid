//! Real Git repository tests for Agent Team child worktrees, checkpoint-safe merges and diffs.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

use braid_core::ports::{
    AgentTeamWorktreeMergeRequest, GitWorkspacePort, WorktreeMergeRequest, WorktreeRequest,
    agent_team_worktree_id,
};
use braid_git::{GitWorkspace, GitWorkspaceConfig, WorktreeDiffRequest, worktree_diff};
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
            "braid-agent-team-wt-{tag}-{}-{}",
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

    fn git_at(&self, dir: &Path, args: &[&str]) -> Output {
        let output = Command::new("git")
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
            .expect("spawn git");
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        output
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

fn workspace_for(tag: &str) -> GitWorkspace {
    let root = std::env::temp_dir().join(format!(
        "braid-agent-team-roots-{tag}-{}-{}",
        std::process::id(),
        nanos()
    ));
    std::fs::create_dir_all(&root).expect("create worktrees root");
    GitWorkspace::new(GitWorkspaceConfig {
        worktrees_root: root,
        previous_worktrees_roots: Vec::new(),
    })
}

fn agent_team_request(repo: &Repo, worker_id: &str, workspace_id: &str) -> WorktreeRequest {
    WorktreeRequest {
        project_id: format!("project-{workspace_id}"),
        repository_root: repo.root.clone(),
        base_branch: Some("main".to_owned()),
        thread_id: agent_team_worktree_id(worker_id),
        workspace_id: workspace_id.to_owned(),
    }
}

fn init_base(tag: &str) -> (Repo, GitWorkspace) {
    let repo = Repo::init(tag);
    repo.write("f.txt", "base\n");
    repo.commit("base");
    (repo, workspace_for(tag))
}

#[tokio::test]
async fn agent_team_worktree_uses_distinct_branch_directory_and_lock() {
    let (repo, ws) = init_base("layout");
    let checkout = ws
        .create_worktree(agent_team_request(&repo, "run-1", "ws-agent-team-1"))
        .await
        .expect("create agent_team worktree");

    assert_eq!(checkout.branch_name, "braid/agent-team-run-1");
    assert_eq!(
        checkout
            .worktree_path
            .file_name()
            .expect("worktree name")
            .to_string_lossy(),
        "braid-agent-team-run-1"
    );
    assert!(checkout.worktree_path.join("f.txt").exists());
    assert!(repo.is_clean());

    let listing = repo.stdout(&["worktree", "list", "--porcelain"]);
    let block = listing
        .split("\n\n")
        .find(|block| block.contains(&checkout.worktree_path.to_string_lossy().to_string()))
        .expect("registered worktree");
    assert!(
        block.lines().any(|line| line.starts_with("locked")),
        "managed agent_team worktree must stay locked: {block}"
    );
}

#[tokio::test]
async fn agent_team_worktree_reads_committed_and_working_tree_diff_against_base() {
    let (repo, ws) = init_base("diff");
    let checkout = ws
        .create_worktree(agent_team_request(&repo, "run-diff", "ws-agent-team-diff"))
        .await
        .expect("create agent_team worktree");

    repo.write_at(&checkout.worktree_path, "committed.txt", "committed\n");
    repo.commit_at(&checkout.worktree_path, "agent_team commit");
    repo.write_at(
        &checkout.worktree_path,
        "f.txt",
        "changed in working tree\n",
    );
    repo.write_at(&checkout.worktree_path, "untracked.txt", "untracked\n");

    let page = worktree_diff(WorktreeDiffRequest {
        project_root: repo.root.clone(),
        worktree_path: checkout.worktree_path.clone(),
        base_ref: Some("main".to_owned()),
        file_path: None,
        limit: Some(200),
        cursor: 0,
        include_patches: true,
    })
    .await
    .expect("agent_team diff");
    let paths: Vec<&str> = page.files.iter().map(|file| file.path.as_str()).collect();
    assert!(paths.contains(&"committed.txt"), "{paths:?}");
    assert!(paths.contains(&"f.txt"), "{paths:?}");
    assert!(paths.contains(&"untracked.txt"), "{paths:?}");
    assert_eq!(page.total_files, Some(3));
    let patches = page
        .patches
        .iter()
        .map(|patch| patch.patch.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(patches.contains("+committed"));
    assert!(patches.contains("+changed in working tree"));
    assert!(patches.contains("+untracked"));
}

#[tokio::test]
async fn clean_agent_team_merge_updates_main_and_removes_worktree() {
    let (repo, ws) = init_base("clean-merge");
    let checkout = ws
        .create_worktree(agent_team_request(
            &repo,
            "run-clean",
            "ws-agent-team-clean",
        ))
        .await
        .expect("create agent_team worktree");
    repo.write_at(&checkout.worktree_path, "f.txt", "agent_team change\n");
    repo.commit_at(&checkout.worktree_path, "agent_team work");
    let source_branch = checkout.branch_name.clone();

    let merged = ws
        .merge_worktree(WorktreeMergeRequest {
            project_id: "project-ws-agent-team-clean".to_owned(),
            worktree_path: checkout.worktree_path.clone(),
            merge_target_branch: "main".to_owned(),
        })
        .await
        .expect("clean merge");
    assert!(!merged.merged_commit_sha.is_empty());
    assert_eq!(
        std::fs::read_to_string(repo.root.join("f.txt")).expect("main file"),
        "agent_team change\n"
    );
    assert!(repo.is_clean());
    assert!(
        repo.stdout(&["branch", "--list", &source_branch])
            .contains(&source_branch),
        "source branch remains after a merge"
    );

    ws.remove_worktree("project-ws-agent-team-clean", &checkout.worktree_path, true)
        .await
        .expect("remove merged worktree");
    assert!(!checkout.worktree_path.exists());
}

#[tokio::test]
async fn conflicting_agent_team_merge_aborts_and_preserves_parent_and_source() {
    let (repo, ws) = init_base("conflict");
    let checkout = ws
        .create_worktree(agent_team_request(
            &repo,
            "run-conflict",
            "ws-agent-team-conflict",
        ))
        .await
        .expect("create agent_team worktree");
    repo.write_at(&checkout.worktree_path, "f.txt", "agent_team side\n");
    repo.commit_at(&checkout.worktree_path, "agent_team change");
    repo.write("f.txt", "main side\n");
    repo.commit("main change");

    let result = ws
        .merge_worktree(WorktreeMergeRequest {
            project_id: "project-ws-agent-team-conflict".to_owned(),
            worktree_path: checkout.worktree_path.clone(),
            merge_target_branch: "main".to_owned(),
        })
        .await;
    let error = result.expect_err("conflicting merge must fail");
    assert_eq!(error.code, ErrorCode::WorktreeConflict, "{}", error.message);

    assert_eq!(
        std::fs::read_to_string(repo.root.join("f.txt")).expect("main file"),
        "main side\n",
        "main checkout keeps its pre-merge contents"
    );
    assert!(repo.is_clean(), "main checkout index and tree stay clean");
    assert!(
        !repo.root.join(".git/MERGE_HEAD").exists(),
        "merge state is aborted"
    );
    assert!(
        checkout.worktree_path.join("f.txt").exists(),
        "source worktree stays on disk after conflict"
    );
    assert_eq!(
        std::fs::read_to_string(checkout.worktree_path.join("f.txt")).expect("source file"),
        "agent_team side\n"
    );
}

#[tokio::test]
async fn force_discard_removes_dirty_agent_team_worktree_and_registration() {
    let (repo, ws) = init_base("discard");
    let checkout = ws
        .create_worktree(agent_team_request(
            &repo,
            "run-discard",
            "ws-agent-team-discard",
        ))
        .await
        .expect("create agent_team worktree");
    repo.write_at(&checkout.worktree_path, "f.txt", "dirty work\n");
    repo.write_at(&checkout.worktree_path, "extra.txt", "untracked\n");

    let refused = ws
        .remove_worktree(
            "project-ws-agent-team-discard",
            &checkout.worktree_path,
            false,
        )
        .await;
    let refused = refused.expect_err("dirty worktree requires force");
    assert_eq!(
        refused.code,
        ErrorCode::DirtyWorktree,
        "{}",
        refused.message
    );
    assert!(checkout.worktree_path.exists());

    ws.remove_worktree(
        "project-ws-agent-team-discard",
        &checkout.worktree_path,
        true,
    )
    .await
    .expect("force discard");
    assert!(!checkout.worktree_path.exists());
    let listing = repo.stdout(&["worktree", "list", "--porcelain"]);
    assert!(
        !listing.contains(&checkout.worktree_path.to_string_lossy().to_string()),
        "discarded worktree registration is pruned: {listing}"
    );
}

#[tokio::test]
async fn agent_team_merge_snapshots_uncommitted_child_changes_before_merging() {
    let (repo, ws) = init_base("agent-team-dirty");
    let checkout = ws
        .create_worktree(agent_team_request(
            &repo,
            "run-dirty",
            "ws-agent-team-dirty",
        ))
        .await
        .expect("create agent_team worktree");
    repo.write_at(&checkout.worktree_path, "f.txt", "edge change\n");
    repo.write_at(&checkout.worktree_path, "added.txt", "new file\n");

    let merged = ws
        .merge_agent_team_worktree(AgentTeamWorktreeMergeRequest {
            project_id: "project-ws-agent-team-dirty".to_owned(),
            worktree_path: checkout.worktree_path.clone(),
            target_worktree_path: repo.root.clone(),
            merge_target_branch: "main".to_owned(),
        })
        .await
        .expect("dirty child snapshot merge");
    assert!(!merged.merged_commit_sha.is_empty());
    assert_eq!(
        std::fs::read_to_string(repo.root.join("f.txt")).expect("main file"),
        "edge change\n"
    );
    assert_eq!(
        std::fs::read_to_string(repo.root.join("added.txt")).expect("added file"),
        "new file\n"
    );
    assert!(repo.is_clean(), "main checkout is clean after merge");
    assert_eq!(
        repo.stdout(&["log", "-1", "--pretty=%s", &checkout.branch_name]),
        "chore(agent_team): snapshot child run changes"
    );
}

#[tokio::test]
async fn agent_team_merge_targets_isolated_parent_worktree() {
    let (repo, ws) = init_base("agent-team-parent-wt");
    let parent = ws
        .create_worktree(WorktreeRequest {
            project_id: "project-parent".to_owned(),
            repository_root: repo.root.clone(),
            base_branch: Some("main".to_owned()),
            thread_id: "parent-thread".to_owned(),
            workspace_id: "ws-parent".to_owned(),
        })
        .await
        .expect("create parent worktree");
    let child = ws
        .create_worktree(WorktreeRequest {
            project_id: "project-parent".to_owned(),
            repository_root: repo.root.clone(),
            base_branch: Some(parent.branch_name.clone()),
            thread_id: agent_team_worktree_id("run-parent-child"),
            workspace_id: "ws-parent-child".to_owned(),
        })
        .await
        .expect("create child worktree");
    repo.write_at(&child.worktree_path, "f.txt", "child into parent\n");
    repo.commit_at(&child.worktree_path, "child work");

    let merged = ws
        .merge_agent_team_worktree(AgentTeamWorktreeMergeRequest {
            project_id: "project-parent".to_owned(),
            worktree_path: child.worktree_path.clone(),
            target_worktree_path: parent.worktree_path.clone(),
            merge_target_branch: parent.branch_name.clone(),
        })
        .await
        .expect("merge into isolated parent worktree");
    assert!(!merged.merged_commit_sha.is_empty());
    assert_eq!(
        std::fs::read_to_string(parent.worktree_path.join("f.txt")).expect("parent file"),
        "child into parent\n"
    );
    assert_eq!(
        std::fs::read_to_string(repo.root.join("f.txt")).expect("main file"),
        "base\n",
        "main checkout stays on main and is untouched"
    );
    assert!(repo.is_clean());
    assert_eq!(
        repo.stdout(&["rev-parse", "--abbrev-ref", "HEAD"]),
        "main".to_owned()
    );
    assert!(
        repo.stdout_at(&parent.worktree_path, &["status", "--porcelain"])
            .is_empty()
    );
}

#[tokio::test]
async fn conflicting_agent_team_merge_into_isolated_parent_worktree_aborts_cleanly() {
    let (repo, ws) = init_base("agent-team-parent-wt-conflict");
    let parent = ws
        .create_worktree(WorktreeRequest {
            project_id: "project-parent-conflict".to_owned(),
            repository_root: repo.root.clone(),
            base_branch: Some("main".to_owned()),
            thread_id: "parent-conflict".to_owned(),
            workspace_id: "ws-parent-conflict".to_owned(),
        })
        .await
        .expect("create parent worktree");
    let child = ws
        .create_worktree(WorktreeRequest {
            project_id: "project-parent-conflict".to_owned(),
            repository_root: repo.root.clone(),
            base_branch: Some(parent.branch_name.clone()),
            thread_id: agent_team_worktree_id("run-parent-conflict"),
            workspace_id: "ws-parent-conflict-child".to_owned(),
        })
        .await
        .expect("create child worktree");
    repo.write_at(&child.worktree_path, "f.txt", "child side\n");
    repo.commit_at(&child.worktree_path, "child side");
    repo.write_at(&parent.worktree_path, "f.txt", "parent side\n");
    repo.commit_at(&parent.worktree_path, "parent side");

    let error = ws
        .merge_agent_team_worktree(AgentTeamWorktreeMergeRequest {
            project_id: "project-parent-conflict".to_owned(),
            worktree_path: child.worktree_path.clone(),
            target_worktree_path: parent.worktree_path.clone(),
            merge_target_branch: parent.branch_name.clone(),
        })
        .await
        .expect_err("conflicting parent worktree merge must fail");
    assert_eq!(error.code, ErrorCode::WorktreeConflict, "{}", error.message);
    assert_eq!(
        std::fs::read_to_string(parent.worktree_path.join("f.txt")).expect("parent file"),
        "parent side\n",
        "parent worktree keeps its pre-merge contents"
    );
    assert!(
        repo.stdout_at(&parent.worktree_path, &["status", "--porcelain"])
            .is_empty(),
        "parent worktree index and tree stay clean after abort"
    );
    let git_dir = repo.stdout_at(
        &parent.worktree_path,
        &["rev-parse", "--path-format=absolute", "--git-dir"],
    );
    assert!(
        !Path::new(&git_dir).join("MERGE_HEAD").exists(),
        "parent worktree merge state is aborted"
    );
    assert_eq!(
        std::fs::read_to_string(repo.root.join("f.txt")).expect("main file"),
        "base\n"
    );
    assert!(repo.is_clean());
    assert!(child.worktree_path.join("f.txt").exists());
    assert_eq!(
        std::fs::read_to_string(child.worktree_path.join("f.txt")).expect("child file"),
        "child side\n"
    );
}

#[test]
fn worker_branch_naming_derives_from_worker_id() {
    assert_eq!(
        GitWorkspace::agent_team_worktree_branch_name("worker-42").expect("branch name"),
        "braid/agent-team-worker-42"
    );
    let invalid = GitWorkspace::agent_team_worktree_branch_name("../escape")
        .expect_err("unsafe worker id is rejected");
    assert_eq!(invalid.code(), ErrorCode::ValidationFailed);
}

#[tokio::test]
async fn review_mount_path_resolves_unmerged_worker_worktree_read_only() {
    let (repo, ws) = init_base("review-mount");
    let checkout = ws
        .create_worktree(agent_team_request(
            &repo,
            "worker-review",
            "ws-worker-review",
        ))
        .await
        .expect("create worker worktree");
    repo.write_at(&checkout.worktree_path, "review.txt", "pending review\n");
    repo.commit_at(&checkout.worktree_path, "worker review work");
    repo.write_at(&checkout.worktree_path, "uncommitted.txt", "dirty\n");
    let main_before = repo.stdout(&["rev-parse", "main"]);
    let status_before = repo.stdout_at(&checkout.worktree_path, &["status", "--porcelain"]);

    let mounted = GitWorkspace::agent_team_review_mount_path(&repo.root, "worker-review")
        .expect("review mount path");
    assert_eq!(
        mounted,
        checkout
            .worktree_path
            .canonicalize()
            .expect("canonical worktree path")
    );
    assert_eq!(
        repo.stdout(&["rev-parse", "main"]),
        main_before,
        "resolving the review mount must not merge or move the main branch"
    );
    assert_eq!(
        repo.stdout_at(&checkout.worktree_path, &["status", "--porcelain"]),
        status_before,
        "resolving the review mount must not touch the worker worktree"
    );
    assert_eq!(
        std::fs::read_to_string(repo.root.join("f.txt")).expect("main file"),
        "base\n",
        "unmerged worker work is not applied to main"
    );
    assert!(
        !repo
            .stdout(&["branch", "--merged", "main"])
            .contains("braid/agent-team-worker-review"),
        "worker branch stays unmerged"
    );

    let missing = GitWorkspace::agent_team_review_mount_path(&repo.root, "worker-missing")
        .expect_err("missing worker worktree is rejected");
    assert_eq!(missing.code(), ErrorCode::NotFound);
}

#[tokio::test]
async fn worker_worktree_diff_stat_and_changed_files_cover_committed_working_and_untracked() {
    let (repo, ws) = init_base("evidence");
    let checkout = ws
        .create_worktree(agent_team_request(
            &repo,
            "worker-evidence",
            "ws-worker-evidence",
        ))
        .await
        .expect("create worker worktree");
    repo.write_at(&checkout.worktree_path, "committed.txt", "committed\n");
    repo.write_at(&checkout.worktree_path, "f.txt", "base plus\n");
    repo.commit_at(&checkout.worktree_path, "worker commit");
    repo.write_at(&checkout.worktree_path, "f.txt", "working line\n");
    repo.write_at(&checkout.worktree_path, "untracked.txt", "untracked\n");

    let changed = GitWorkspace::agent_team_worktree_changed_files(
        &repo.root,
        &checkout.worktree_path,
        Some("main"),
    )
    .await
    .expect("changed files evidence");
    let paths: Vec<&str> = changed.iter().map(|file| file.path.as_str()).collect();
    assert_eq!(paths, vec!["committed.txt", "f.txt", "untracked.txt"]);
    assert_eq!(changed[0].additions, Some(1));
    assert_eq!(changed[0].deletions, Some(0));
    assert_eq!(changed[1].additions, Some(1));
    assert_eq!(changed[1].deletions, Some(1));
    assert_eq!(changed[2].additions, Some(1));
    assert_eq!(changed[2].deletions, Some(0));
    for file in &changed {
        assert!(file.diff.is_none());
        assert!(file.is_new.is_none());
        assert!(file.edit_count.is_none());
    }

    let stat = GitWorkspace::agent_team_worktree_diff_stat(
        &repo.root,
        &checkout.worktree_path,
        Some("main"),
    )
    .await
    .expect("diff stat");
    let expected = concat!(
        " committed.txt | 1 +\n",
        " f.txt         | 2 +-\n",
        " untracked.txt | 1 +\n",
        " 3 files changed, 3 insertions(+), 1 deletion(-)"
    );
    assert_eq!(stat, expected);

    let repeated_stat = GitWorkspace::agent_team_worktree_diff_stat(
        &repo.root,
        &checkout.worktree_path,
        Some("main"),
    )
    .await
    .expect("repeated diff stat");
    assert_eq!(repeated_stat, stat, "diff stat is deterministic");
    let repeated_changed = GitWorkspace::agent_team_worktree_changed_files(
        &repo.root,
        &checkout.worktree_path,
        Some("main"),
    )
    .await
    .expect("repeated changed files");
    assert_eq!(repeated_changed, changed, "changed files are deterministic");

    let base_sha = repo.stdout(&["rev-parse", "main"]);
    let stat_by_commit = GitWorkspace::agent_team_worktree_diff_stat(
        &repo.root,
        &checkout.worktree_path,
        Some(&base_sha),
    )
    .await
    .expect("diff stat by base commit");
    assert_eq!(
        stat_by_commit, stat,
        "base commit and base branch produce the same summary"
    );
}

#[tokio::test]
async fn worktree_diff_stat_matches_git_diff_stat_for_tracked_changes() {
    let (repo, ws) = init_base("stat-match");
    let checkout = ws
        .create_worktree(agent_team_request(
            &repo,
            "worker-stat-match",
            "ws-worker-stat-match",
        ))
        .await
        .expect("create worker worktree");
    repo.write_at(&checkout.worktree_path, "added.txt", "one\ntwo\n");
    repo.commit_at(&checkout.worktree_path, "add file");
    repo.write_at(&checkout.worktree_path, "f.txt", "working change\n");

    let stat = GitWorkspace::agent_team_worktree_diff_stat(
        &repo.root,
        &checkout.worktree_path,
        Some("main"),
    )
    .await
    .expect("diff stat");
    let git_stat = String::from_utf8(
        repo.git_at(
            &checkout.worktree_path,
            &["diff", "--stat", "--no-color", "main"],
        )
        .stdout,
    )
    .expect("utf8 git stat");
    assert_eq!(stat, git_stat.trim_end());
}

#[tokio::test]
async fn clean_worktree_has_empty_diff_evidence_and_missing_base_is_not_found() {
    let (repo, ws) = init_base("empty-evidence");
    let checkout = ws
        .create_worktree(agent_team_request(&repo, "worker-empty", "ws-worker-empty"))
        .await
        .expect("create worker worktree");

    let changed = GitWorkspace::agent_team_worktree_changed_files(
        &repo.root,
        &checkout.worktree_path,
        Some("main"),
    )
    .await
    .expect("empty changed files");
    assert!(changed.is_empty());
    let stat = GitWorkspace::agent_team_worktree_diff_stat(
        &repo.root,
        &checkout.worktree_path,
        Some("main"),
    )
    .await
    .expect("empty diff stat");
    assert_eq!(stat, "");

    let missing = GitWorkspace::agent_team_worktree_diff_stat(
        &repo.root,
        &checkout.worktree_path,
        Some("no-such-base"),
    )
    .await
    .expect_err("missing base ref is rejected");
    assert_eq!(missing.code(), ErrorCode::NotFound);
}
