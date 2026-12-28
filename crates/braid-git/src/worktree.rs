//! External worktree creation, removal and merge lifecycle.
//!
//! A managed workspace starts at `{worktrees_root}/{repo_name}/other-{short_thread_id}` and sits
//! on the branch `other/{short_thread_id}`, derived deterministically from the thread id. After the
//! first task message a readable `<category>/<slug>` name may be applied once through
//! `rename_worktree`, which moves the directory to the branch name with `/` replaced by `-`. A
//! taken branch or directory gains a `-2`, `-3`, ... suffix; the branch and directory keep the same
//! suffix so the `/` to `-` relationship still holds.
//!
//! Every managed checkout is `git worktree lock`ed for as long as Braid owns it. Git then refuses
//! an external `git worktree remove`, even with `--force`, and only `remove_worktree` releases the
//! lock, so a concurrent cleanup cannot pull the directory out from under a running turn.

use braid_core::sync::MutexRecovery;
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

use crate::branches::repository_default_branch;
use crate::checkpoint;
use crate::error::GitError;
use crate::lock::{RepoLock, with_lock_retry};
use crate::{args, git_capture, git_failure_message, git_succeeds, git_text, identity_overrides};
use async_trait::async_trait;
use braid_core::ports::{
    AgentTeamWorktreeMergeRequest, CheckpointDeletion, CheckpointRequest, CheckpointRestoreOutcome,
    CheckpointRestoreRequest, CheckpointSnapshot, GitWorkspacePort, PortError,
    WorkspaceCommitOutcome, WorkspaceCommitRequest, WorkspacePushOutcome, WorkspacePushRequest,
    WorktreeBootstrapOutcome, WorktreeBootstrapRequest, WorktreeCheckout, WorktreeFinishOutcome,
    WorktreeFinishRequest, WorktreeMergeOutcome, WorktreeMergeRequest, WorktreeRenameOutcome,
    WorktreeRenameRequest, WorktreeReopenOutcome, WorktreeReopenRequest, WorktreeRequest,
};
use braid_core::worktree_naming::{placeholder_branch_name, worktree_directory_name};
use braid_protocol::domain::ToolFileChange;
use braid_protocol::http::DiffFileSummary;

/// Configuration for the managed worktree root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitWorkspaceConfig {
    /// Root directory that holds every managed repository directory.
    pub worktrees_root: PathBuf,
    /// Roots used by earlier configurations; still recognized for guarded removal.
    pub previous_worktrees_roots: Vec<PathBuf>,
}

/// Shared locations and naming for one submodule worktree recursion level.
#[derive(Clone, Copy)]
struct SubmoduleWorktreeEnv<'a> {
    worktree_path: &'a Path,
    main_root: &'a Path,
    branch_name: &'a str,
    lock_reason: &'a str,
}

/// Git-backed implementation of the workspace and checkpoint port.
pub struct GitWorkspace {
    pub(crate) config: GitWorkspaceConfig,
    pub(crate) locks: RepoLock,
    pub(crate) repositories: Mutex<HashMap<String, PathBuf>>,
}

impl GitWorkspace {
    /// Build an adapter from an explicit worktree root configuration.
    pub fn new(config: GitWorkspaceConfig) -> Self {
        Self {
            config,
            locks: RepoLock::default(),
            repositories: Mutex::new(HashMap::new()),
        }
    }

    /// Remember the shared repository a project's managed work is rooted in.
    pub(crate) fn remember_repository(&self, project_id: &str, repository_root: &Path) {
        let mut repositories = self.repositories.lock_or_recover();
        repositories.insert(project_id.to_owned(), repository_root.to_path_buf());
    }

    /// The shared repository recorded for a project.
    pub(crate) fn repository_for(&self, project_id: &str) -> Option<PathBuf> {
        self.repositories.lock_or_recover().get(project_id).cloned()
    }

    fn managed_roots(&self) -> Vec<&Path> {
        std::iter::once(self.config.worktrees_root.as_path())
            .chain(
                self.config
                    .previous_worktrees_roots
                    .iter()
                    .map(PathBuf::as_path),
            )
            .collect()
    }

    fn validate_roots(&self) -> Result<(), GitError> {
        for root in self.managed_roots() {
            if !root.is_absolute() || root.parent().is_none() {
                return Err(GitError::forbidden(format!(
                    "managed worktree root must be a non-root absolute path: {}",
                    root.display()
                )));
            }
        }
        Ok(())
    }

    /// Resolve a candidate path and require it to be a direct second-level managed directory.
    fn managed_guard(&self, candidate: &Path) -> Result<PathBuf, GitError> {
        let canonical = candidate.canonicalize().map_err(|error| {
            GitError::forbidden(format!(
                "worktree path is not a managed directory: {} ({error})",
                candidate.display()
            ))
        })?;
        for root in self.managed_roots() {
            let Ok(root) = root.canonicalize() else {
                continue;
            };
            let Ok(relative) = canonical.strip_prefix(&root) else {
                continue;
            };
            let components: Vec<Component<'_>> = relative.components().collect();
            if components.len() == 2
                && components
                    .iter()
                    .all(|component| matches!(component, Component::Normal(_)))
            {
                return Ok(canonical);
            }
        }
        Err(GitError::forbidden(format!(
            "worktree path escapes its managed root: {}",
            canonical.display()
        )))
    }

    /// Validate a managed checkout location whose leaf may not exist yet.
    ///
    /// `managed_guard` canonicalizes the target, which cannot work after a clean removed it. This
    /// guard validates the parent instead, creates a missing repository directory, and refuses a
    /// symlinked leaf so a reopen never writes through a link that escaped the managed root.
    fn managed_target_guard(&self, candidate: &Path) -> Result<PathBuf, GitError> {
        if !candidate.is_absolute() {
            return Err(GitError::forbidden(format!(
                "worktree path must be absolute: {}",
                candidate.display()
            )));
        }
        if candidate.components().any(|component| {
            matches!(
                component,
                Component::ParentDir | Component::CurDir | Component::Prefix(_)
            )
        }) {
            return Err(GitError::forbidden(format!(
                "worktree path contains a non-normal component: {}",
                candidate.display()
            )));
        }
        let leaf = candidate
            .file_name()
            .ok_or_else(|| GitError::forbidden("worktree path has no final component"))?;
        let parent = candidate
            .parent()
            .ok_or_else(|| GitError::forbidden("worktree path has no parent"))?;
        if let Ok(metadata) = std::fs::symlink_metadata(candidate)
            && metadata.file_type().is_symlink()
        {
            return Err(GitError::forbidden(format!(
                "worktree path is a symbolic link: {}",
                candidate.display()
            )));
        }
        match std::fs::symlink_metadata(parent) {
            Ok(metadata) => {
                if metadata.file_type().is_symlink() {
                    return Err(GitError::forbidden(format!(
                        "worktree parent is a symbolic link: {}",
                        parent.display()
                    )));
                }
                if !metadata.is_dir() {
                    return Err(GitError::worktree_conflict(format!(
                        "worktree parent is not a directory: {}",
                        parent.display()
                    )));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                std::fs::create_dir_all(parent)?;
            }
            Err(error) => return Err(error.into()),
        }
        // Compare canonical paths: on macOS the configured root may live under `/var`, whose real
        // path is `/private/var`, and a lexical prefix check would reject a perfectly valid path.
        let canonical_parent = parent.canonicalize()?;
        for root in self.managed_roots() {
            let Ok(root) = root.canonicalize() else {
                continue;
            };
            let Ok(relative) = canonical_parent.strip_prefix(&root) else {
                continue;
            };
            let components: Vec<Component<'_>> = relative.components().collect();
            if components.len() == 1
                && components
                    .iter()
                    .all(|component| matches!(component, Component::Normal(_)))
            {
                return Ok(canonical_parent.join(leaf));
            }
        }
        Err(GitError::forbidden(format!(
            "worktree path is outside every managed root: {}",
            candidate.display()
        )))
    }

    /// Lock one checkout, treating an existing lock as success.
    ///
    /// The caller already holds the project lock, so this never re-enters it: creation locks the
    /// fresh checkout before the workspace row exists, and the startup pass restores a lock the
    /// same way.
    fn lock_checkout(
        &self,
        runner: &Path,
        worktree_path: &Path,
        reason: &str,
    ) -> Result<(), GitError> {
        if checkout_is_locked(runner, worktree_path)? {
            return Ok(());
        }
        let mut lock = args(&["worktree", "lock", "--reason"]);
        lock.push(reason.to_owned());
        lock.push(worktree_path.to_string_lossy().into_owned());
        let output = git_capture(runner, &lock)?;
        if !output.status.success() {
            return Err(GitError::git_unavailable(git_failure_message(
                &lock, &output,
            )));
        }
        Ok(())
    }

    async fn ensure_worktree_locked_inner(
        &self,
        project_id: &str,
        worktree_path: &Path,
        reason: &str,
    ) -> Result<(), GitError> {
        let _guard = self.locks.acquire(project_id).await;
        self.validate_roots()?;
        let canonical = self.managed_guard(worktree_path)?;
        let common = common_dir(&canonical)?;
        let main_root = main_checkout_root(&common)?;
        self.lock_checkout(&main_root, &canonical, reason)?;
        for submodule in initialized_submodules(&canonical, &main_root)? {
            let sub_worktree = canonical.join(&submodule.path);
            if is_linked_worktree_of(&sub_worktree, &submodule.common) {
                self.lock_checkout(&submodule.main, &sub_worktree, reason)
                    .map_err(|error| with_submodule_context(&submodule.path, error))?;
            }
        }
        Ok(())
    }

    async fn create_worktree_inner(
        &self,
        request: WorktreeRequest,
    ) -> Result<WorktreeCheckout, GitError> {
        let _guard = self.locks.acquire(&request.project_id).await;
        self.validate_roots()?;

        let repository_root = request.repository_root.canonicalize().map_err(|error| {
            GitError::git_unavailable(format!(
                "repository root is not usable: {} ({error})",
                request.repository_root.display()
            ))
        })?;
        let repo_name = repository_root
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| !name.is_empty())
            .ok_or_else(|| GitError::git_unavailable("repository root has no directory name"))?;
        // Fail with the reason instead of git's raw `rev-parse` text when the
        // directory stopped being a repository after it was registered.
        if !crate::is_repository(&repository_root) {
            return Err(GitError::git_unavailable(format!(
                "project root is not a Git repository: {}",
                repository_root.display()
            )));
        }
        let base_branch = match request.base_branch.as_deref() {
            Some(base) => {
                let verify = args(&[
                    "rev-parse",
                    "--verify",
                    "--quiet",
                    "--end-of-options",
                    &format!("{base}^{{commit}}"),
                ]);
                if !git_succeeds(&repository_root, &verify) {
                    return Err(GitError::validation(format!(
                        "base branch `{base}` does not exist"
                    )));
                }
                base.to_owned()
            }
            None => repository_default_branch(&repository_root)?.ok_or_else(|| {
                GitError::validation("repository has no local branch to use as a worktree base")
            })?,
        };
        // Thread worktrees use the deterministic placeholder branch until a readable name is
        // generated; Agent Team worker worktrees use the distinct `braid/agent-team-*` namespace so
        // they never collide with thread worktrees.
        let (branch_name, directory_base) = managed_worktree_names(&request.thread_id)?;
        let common = common_dir(&repository_root)?;
        let main_root = main_checkout_root(&common)?;
        let parent = self.config.worktrees_root.join(&repo_name);
        std::fs::create_dir_all(&parent)?;

        let mut suffix = 1u32;
        let worktree_path = loop {
            let name = if suffix == 1 {
                directory_base.clone()
            } else {
                format!("{directory_base}-{suffix}")
            };
            let candidate = parent.join(name);
            match std::fs::symlink_metadata(&candidate) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => break candidate,
                Err(error) => return Err(error.into()),
                Ok(metadata) => {
                    if metadata.file_type().is_symlink() {
                        // A link into a real managed directory is treated as a collision; a link
                        // that leaves the managed root is rejected instead of followed.
                        self.managed_guard(&candidate)?;
                    }
                }
            }
            suffix += 1;
            if suffix > 1_000 {
                return Err(GitError::validation(
                    "no free managed worktree directory was found",
                ));
            }
        };

        let previous_top_branch = branch_head(&repository_root, &branch_name);
        let mut add = args(&["worktree", "add", "-B", &branch_name]);
        add.push(worktree_path.to_string_lossy().into_owned());
        add.push(base_branch.clone());
        let output = git_capture(&repository_root, &add)?;
        if !output.status.success() {
            let message = git_failure_message(&add, &output);
            if worktree_registration(&repository_root, &worktree_path)
                .ok()
                .flatten()
                .is_some()
            {
                remove_linked_worktree_force(&repository_root, &worktree_path);
            }
            restore_branch(
                &repository_root,
                &branch_name,
                previous_top_branch.as_deref(),
            );
            return Err(if looks_like_worktree_conflict(&message) {
                GitError::worktree_conflict(message)
            } else {
                GitError::git_unavailable(message)
            });
        }
        let lock_reason = braid_core::ports::worktree_lock_reason(&request.workspace_id);
        // Lock the checkout before it is announced, so the workspace is never observable to an
        // external cleanup as an unlocked tree. A lock that cannot be set fails the creation and
        // removes the fresh checkout instead of leaving an unprotected managed directory behind.
        if let Err(error) = self.lock_checkout(&repository_root, &worktree_path, &lock_reason) {
            remove_linked_worktree_force(&repository_root, &worktree_path);
            restore_branch(
                &repository_root,
                &branch_name,
                previous_top_branch.as_deref(),
            );
            return Err(error);
        }
        if let Err(error) = self
            .create_submodule_worktrees(&worktree_path, &main_root, &branch_name, &lock_reason)
            .await
        {
            remove_linked_worktree_force(&repository_root, &worktree_path);
            restore_branch(
                &repository_root,
                &branch_name,
                previous_top_branch.as_deref(),
            );
            return Err(error);
        }
        self.remember_repository(&request.project_id, &repository_root);

        Ok(WorktreeCheckout {
            branch_name,
            worktree_path,
            base_branch,
        })
    }

    /// Create one linked worktree per initialized submodule on `branch_name`.
    ///
    /// Any failure rolls back every submodule worktree already created by this call, including a
    /// branch the call created or moved, so retrying never sees a half-built cross-repository
    /// workspace.
    async fn create_submodule_worktrees(
        &self,
        worktree_path: &Path,
        main_root: &Path,
        branch_name: &str,
        lock_reason: &str,
    ) -> Result<(), GitError> {
        let mut created: Vec<CreatedSubmoduleWorktree> = Vec::new();
        let env = SubmoduleWorktreeEnv {
            worktree_path,
            main_root,
            branch_name,
            lock_reason,
        };
        let result = self.create_submodule_worktrees_in(&env, "", 0, &mut created);
        if let Err(error) = result {
            rollback_created_submodule_worktrees(&created);
            return Err(error);
        }
        Ok(())
    }

    fn create_submodule_worktrees_in(
        &self,
        env: &SubmoduleWorktreeEnv<'_>,
        prefix: &str,
        depth: usize,
        created: &mut Vec<CreatedSubmoduleWorktree>,
    ) -> Result<(), GitError> {
        let SubmoduleWorktreeEnv {
            worktree_path,
            main_root,
            branch_name,
            lock_reason,
        } = *env;
        if depth > MAX_SUBMODULE_DEPTH {
            return Err(GitError::validation(format!(
                "submodule nesting exceeds {MAX_SUBMODULE_DEPTH} levels"
            )));
        }
        for submodule in direct_initialized_submodules(worktree_path, main_root)? {
            let full_path = join_git_path(prefix, &submodule.path);
            let sub_worktree = worktree_path.join(&submodule.path);
            let base = resolve_gitlink_commit(&submodule.main, &submodule.gitlink)
                .map_err(|error| with_submodule_context(&full_path, error))?;
            let previous_branch = branch_head(&submodule.main, branch_name);
            let _ = git_capture(&submodule.main, &args(&["worktree", "prune"]));
            let mut add = args(&["worktree", "add", "-B", branch_name]);
            add.push(sub_worktree.to_string_lossy().into_owned());
            add.push(base);
            let output = git_capture(&submodule.main, &add)?;
            if !output.status.success() {
                restore_branch(&submodule.main, branch_name, previous_branch.as_deref());
                let message = format!(
                    "submodule `{}`: {}",
                    full_path,
                    git_failure_message(&add, &output)
                );
                return Err(if looks_like_worktree_conflict(&message) {
                    GitError::worktree_conflict(message)
                } else {
                    GitError::git_unavailable(message)
                });
            }
            created.push(CreatedSubmoduleWorktree {
                runner: submodule.main.clone(),
                worktree_path: sub_worktree.clone(),
                branch: branch_name.to_owned(),
                previous_branch,
            });
            if let Err(error) = self.lock_checkout(&submodule.main, &sub_worktree, lock_reason) {
                return Err(with_submodule_context(&full_path, error));
            }
            let child_env = SubmoduleWorktreeEnv {
                worktree_path: &sub_worktree,
                main_root: &submodule.main,
                branch_name,
                lock_reason,
            };
            self.create_submodule_worktrees_in(&child_env, &full_path, depth + 1, created)?;
        }
        Ok(())
    }

    /// Restore the parent checkout's submodule worktrees after adoption or creation.
    ///
    /// An existing linked worktree on the thread branch is adopted and locked, a missing or empty
    /// placeholder is created on the existing branch without resetting it, and any other content
    /// is reported as a conflict and left untouched.
    async fn reconcile_submodule_worktrees(
        &self,
        worktree_path: &Path,
        main_root: &Path,
        branch_name: &str,
        lock_reason: &str,
    ) -> Result<(), GitError> {
        let mut created: Vec<CreatedSubmoduleWorktree> = Vec::new();
        let env = SubmoduleWorktreeEnv {
            worktree_path,
            main_root,
            branch_name,
            lock_reason,
        };
        let result = self.reconcile_submodule_worktrees_in(&env, "", 0, &mut created);
        if let Err(error) = result {
            rollback_created_submodule_worktrees(&created);
            return Err(error);
        }
        Ok(())
    }

    fn reconcile_submodule_worktrees_in(
        &self,
        env: &SubmoduleWorktreeEnv<'_>,
        prefix: &str,
        depth: usize,
        created: &mut Vec<CreatedSubmoduleWorktree>,
    ) -> Result<(), GitError> {
        let SubmoduleWorktreeEnv {
            worktree_path,
            main_root,
            branch_name,
            lock_reason,
        } = *env;
        if depth > MAX_SUBMODULE_DEPTH {
            return Err(GitError::validation(format!(
                "submodule nesting exceeds {MAX_SUBMODULE_DEPTH} levels"
            )));
        }
        for submodule in direct_initialized_submodules(worktree_path, main_root)? {
            let full_path = join_git_path(prefix, &submodule.path);
            let sub_worktree = worktree_path.join(&submodule.path);
            match std::fs::symlink_metadata(&sub_worktree) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
                Ok(metadata) => {
                    if metadata.file_type().is_symlink() {
                        return Err(GitError::forbidden(format!(
                            "submodule `{}` worktree path is a symbolic link: {}",
                            full_path,
                            sub_worktree.display()
                        )));
                    }
                    if !metadata.is_dir() {
                        return Err(GitError::worktree_conflict(format!(
                            "submodule `{}` worktree path is not a directory: {}",
                            full_path,
                            sub_worktree.display()
                        )));
                    }
                    if is_linked_worktree_of(&sub_worktree, &submodule.common) {
                        if checkout_branch(&sub_worktree).as_deref() != Some(branch_name) {
                            return Err(GitError::worktree_conflict(format!(
                                "submodule `{}` worktree is on a different branch: {}",
                                full_path,
                                sub_worktree.display()
                            )));
                        }
                        self.lock_checkout(&submodule.main, &sub_worktree, lock_reason)
                            .map_err(|error| with_submodule_context(&full_path, error))?;
                        let child_env = SubmoduleWorktreeEnv {
                            worktree_path: &sub_worktree,
                            main_root: &submodule.main,
                            branch_name,
                            lock_reason,
                        };
                        self.reconcile_submodule_worktrees_in(
                            &child_env,
                            &full_path,
                            depth + 1,
                            created,
                        )?;
                        continue;
                    }
                    if sub_worktree.join(".git").exists() {
                        return Err(GitError::worktree_conflict(format!(
                            "submodule `{}` path is already a Git checkout: {}",
                            full_path,
                            sub_worktree.display()
                        )));
                    }
                    let mut entries = std::fs::read_dir(&sub_worktree)?;
                    if entries.next().is_some() {
                        return Err(GitError::worktree_conflict(format!(
                            "submodule `{}` worktree path is not empty: {}",
                            full_path,
                            sub_worktree.display()
                        )));
                    }
                    std::fs::remove_dir(&sub_worktree)?;
                }
            }
            // A stale registration may be locked, in which case a plain prune cannot remove
            // it; unlock, attempt removal and prune before adding. Foreign non-empty content
            // returned as a conflict above and is never cleared here.
            remove_linked_worktree_force(&submodule.main, &sub_worktree);
            let previous_branch = branch_head(&submodule.main, branch_name);
            let branch_exists = previous_branch.is_some();
            let _ = git_capture(&submodule.main, &args(&["worktree", "prune"]));
            let mut add = args(&["worktree", "add"]);
            if branch_exists {
                add.push(sub_worktree.to_string_lossy().into_owned());
                add.push(branch_name.to_owned());
            } else {
                let base = resolve_gitlink_commit(&submodule.main, &submodule.gitlink)
                    .map_err(|error| with_submodule_context(&full_path, error))?;
                add.push("-b".to_owned());
                add.push(branch_name.to_owned());
                add.push(sub_worktree.to_string_lossy().into_owned());
                add.push(base);
            }
            let output = git_capture(&submodule.main, &add)?;
            if !output.status.success() {
                restore_branch(&submodule.main, branch_name, previous_branch.as_deref());
                let message = format!(
                    "submodule `{}`: {}",
                    full_path,
                    git_failure_message(&add, &output)
                );
                return Err(if looks_like_worktree_conflict(&message) {
                    GitError::worktree_conflict(message)
                } else {
                    GitError::git_unavailable(message)
                });
            }
            created.push(CreatedSubmoduleWorktree {
                runner: submodule.main.clone(),
                worktree_path: sub_worktree.clone(),
                branch: branch_name.to_owned(),
                previous_branch,
            });
            if let Err(error) = self.lock_checkout(&submodule.main, &sub_worktree, lock_reason) {
                return Err(with_submodule_context(&full_path, error));
            }
            let child_env = SubmoduleWorktreeEnv {
                worktree_path: &sub_worktree,
                main_root: &submodule.main,
                branch_name,
                lock_reason,
            };
            self.reconcile_submodule_worktrees_in(&child_env, &full_path, depth + 1, created)?;
        }
        Ok(())
    }

    /// Restore the recorded checkout without resetting its branch.
    ///
    /// A reopen differs from creation in one load-bearing way: the branch is the thread's existing
    /// history, so an existing branch is checked out as-is and never moved with `-B`. Only a branch
    /// that no longer exists is created from the recorded base.
    async fn reopen_worktree_inner(
        &self,
        request: WorktreeReopenRequest,
    ) -> Result<WorktreeReopenOutcome, GitError> {
        let _guard = self.locks.acquire(&request.project_id).await;
        self.validate_roots()?;
        validate_branch_name(&request.branch_name)?;
        if let Some(base) = &request.base_branch {
            validate_branch_name(base)?;
        }

        let repository_root = request.repository_root.canonicalize().map_err(|error| {
            GitError::git_unavailable(format!(
                "repository root is not usable: {} ({error})",
                request.repository_root.display()
            ))
        })?;
        if !crate::is_repository(&repository_root) {
            return Err(GitError::git_unavailable(format!(
                "project root is not a Git repository: {}",
                repository_root.display()
            )));
        }
        let common = common_dir(&repository_root)?;
        let main_root = main_checkout_root(&common)?;
        // The leaf normally does not exist after a clean, so validate the managed location instead
        // of canonicalizing the target itself.
        let worktree_path = self.managed_target_guard(&request.worktree_path)?;
        // Drop registrations for checkouts removed outside Braid before deciding what is present.
        let _ = git_capture(&repository_root, &args(&["worktree", "prune"]));

        let branch_exists = git_succeeds(
            &repository_root,
            &args(&[
                "show-ref",
                "--verify",
                "--quiet",
                &format!("refs/heads/{}", request.branch_name),
            ]),
        );
        // Ground truth for the explicit response: was the existing branch already in the base?
        // A branch that has to be recreated reports false because no prior work was integrated.
        let branch_integrated = branch_exists
            && request.base_branch.as_deref().is_some_and(|base| {
                git_succeeds(
                    &repository_root,
                    &args(&["merge-base", "--is-ancestor", &request.branch_name, base]),
                )
            });

        let lock_reason = braid_core::ports::worktree_lock_reason(&request.workspace_id);
        let mut adopted = false;
        if let Ok(metadata) = std::fs::symlink_metadata(&worktree_path) {
            if metadata.file_type().is_symlink() {
                return Err(GitError::forbidden(format!(
                    "worktree path is a symbolic link: {}",
                    worktree_path.display()
                )));
            }
            if !metadata.is_dir() {
                return Err(GitError::worktree_conflict(format!(
                    "worktree path is not a directory: {}",
                    worktree_path.display()
                )));
            }
            // Adopt a checkout a previous attempt already created; a retry must not create a
            // second registration or a second lock.
            let existing_common = common_dir(&worktree_path).ok();
            let existing_branch = checkout_branch(&worktree_path);
            if existing_common.as_deref() == Some(common.as_path())
                && existing_branch.as_deref() == Some(request.branch_name.as_str())
            {
                self.lock_checkout(&repository_root, &worktree_path, &lock_reason)?;
                adopted = true;
            } else {
                if existing_branch.is_some() {
                    return Err(GitError::worktree_conflict(format!(
                        "worktree path is already a Git checkout: {}",
                        worktree_path.display()
                    )));
                }
                let mut entries = std::fs::read_dir(&worktree_path)?;
                if entries.next().is_some() {
                    return Err(GitError::worktree_conflict(format!(
                        "worktree path is not empty: {}",
                        worktree_path.display()
                    )));
                }
                std::fs::remove_dir(&worktree_path)?;
                // A crashed add can leave a registration pointing at this now-removed empty leaf.
                let _ = git_capture(&repository_root, &args(&["worktree", "prune"]));
            }
        }

        let previous_top_branch = branch_head(&repository_root, &request.branch_name);
        if !adopted {
            let mut add = args(&["worktree", "add"]);
            if branch_exists {
                add.push(worktree_path.to_string_lossy().into_owned());
                add.push(request.branch_name.clone());
            } else {
                let Some(base) = request.base_branch.as_deref() else {
                    return Err(GitError::validation(format!(
                        "branch `{}` is missing and the workspace has no base branch",
                        request.branch_name
                    )));
                };
                add.push("-b".to_owned());
                add.push(request.branch_name.clone());
                add.push(worktree_path.to_string_lossy().into_owned());
                add.push(base.to_owned());
            }
            let output = git_capture(&repository_root, &add)?;
            if !output.status.success() {
                let message = git_failure_message(&add, &output);
                restore_branch(
                    &repository_root,
                    &request.branch_name,
                    previous_top_branch.as_deref(),
                );
                if looks_like_worktree_conflict(&message) {
                    return Err(GitError::worktree_conflict(message));
                }
                return Err(GitError::git_unavailable(message));
            }
            // Lock before announcing the checkout, exactly like creation.
            if let Err(error) = self.lock_checkout(&repository_root, &worktree_path, &lock_reason) {
                remove_linked_worktree_force(&repository_root, &worktree_path);
                restore_branch(
                    &repository_root,
                    &request.branch_name,
                    previous_top_branch.as_deref(),
                );
                return Err(error);
            }
        }
        if let Err(error) = self
            .reconcile_submodule_worktrees(
                &worktree_path,
                &main_root,
                &request.branch_name,
                &lock_reason,
            )
            .await
        {
            // A parent adopted in this call stays intact; a parent created in this call is removed
            // together with a branch this call recreated, leaving no partial relay behind.
            if !adopted {
                remove_linked_worktree_force(&repository_root, &worktree_path);
                restore_branch(
                    &repository_root,
                    &request.branch_name,
                    previous_top_branch.as_deref(),
                );
            }
            return Err(error);
        }
        self.remember_repository(&request.project_id, &repository_root);

        Ok(WorktreeReopenOutcome {
            branch_name: request.branch_name,
            worktree_path,
            branch_recreated: !branch_exists,
            branch_integrated,
            created: !adopted,
        })
    }

    async fn rename_worktree_inner(
        &self,
        request: WorktreeRenameRequest,
    ) -> Result<WorktreeRenameOutcome, GitError> {
        let _guard = self.locks.acquire(&request.project_id).await;
        self.validate_roots()?;
        validate_branch_name(&request.branch_name)?;
        validate_branch_name(&request.proposed_branch)?;

        let repository_root = request.repository_root.canonicalize().map_err(|error| {
            GitError::git_unavailable(format!(
                "repository root is not usable: {} ({error})",
                request.repository_root.display()
            ))
        })?;
        if !crate::is_repository(&repository_root) {
            return Err(GitError::git_unavailable(format!(
                "project root is not a Git repository: {}",
                repository_root.display()
            )));
        }
        let canonical = self.managed_guard(&request.worktree_path)?;
        if checkout_branch(&canonical).as_deref() != Some(request.branch_name.as_str()) {
            return Err(GitError::worktree_conflict(format!(
                "worktree is not on branch `{}`: {}",
                request.branch_name,
                canonical.display()
            )));
        }
        if request.branch_name == request.proposed_branch {
            return Ok(WorktreeRenameOutcome {
                branch_name: request.branch_name,
                worktree_path: canonical,
            });
        }
        let common = common_dir(&canonical)?;
        let main_root = main_checkout_root(&common)?;
        let submodules = initialized_submodules(&canonical, &main_root)?;
        let mut states: Vec<RenameSubmoduleState> = Vec::new();
        for submodule in &submodules {
            let old_path = canonical.join(&submodule.path);
            if !submodule_moves_with_parent(&old_path, submodule)? {
                continue;
            }
            let was_locked = checkout_is_locked(&submodule.main, &old_path)
                .map_err(|error| with_submodule_context(&submodule.path, error))?;
            let renames_branch =
                checkout_branch(&old_path).as_deref() == Some(request.branch_name.as_str());
            states.push(RenameSubmoduleState {
                path: submodule.path.clone(),
                main: submodule.main.clone(),
                old_path,
                new_path: PathBuf::new(),
                staging_path: PathBuf::new(),
                was_locked,
                renames_branch,
                moved_to_new: false,
            });
        }
        let repo_name = repository_root
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| !name.is_empty())
            .ok_or_else(|| GitError::git_unavailable("repository root has no directory name"))?;
        let parent = self.config.worktrees_root.join(&repo_name);
        std::fs::create_dir_all(&parent)?;

        let mut suffix = 1u32;
        let (branch_name, worktree_path) = loop {
            let candidate_branch = if suffix == 1 {
                request.proposed_branch.clone()
            } else {
                format!("{}-{suffix}", request.proposed_branch)
            };
            let candidate_path = parent.join(worktree_directory_name(&candidate_branch));
            let mut branch_exists = local_branch_exists(&repository_root, &candidate_branch);
            for state in &states {
                if branch_exists {
                    break;
                }
                branch_exists = local_branch_exists(&state.main, &candidate_branch);
            }
            let path_taken = match std::fs::symlink_metadata(&candidate_path) {
                Ok(_) => true,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
                Err(error) => return Err(error.into()),
            };
            if !branch_exists && !path_taken {
                break (candidate_branch, candidate_path);
            }
            suffix += 1;
            if suffix > 1_000 {
                return Err(GitError::validation(
                    "no free managed worktree name was found",
                ));
            }
        };
        let staging = create_rename_staging_dir(&parent)?;
        for (index, state) in states.iter_mut().enumerate() {
            state.new_path = worktree_path.join(&state.path);
            state.staging_path = staging.join(format!("sub-{index}"));
        }
        let submodule_depth = |path: &str| path.split('/').filter(|part| !part.is_empty()).count();
        let mut staging_order: Vec<usize> = (0..states.len()).collect();
        staging_order.sort_by_key(|&index| std::cmp::Reverse(submodule_depth(&states[index].path)));
        let mut final_order: Vec<usize> = (0..states.len()).collect();
        final_order.sort_by_key(|&index| submodule_depth(&states[index].path));

        let parent_was_locked = checkout_is_locked(&repository_root, &canonical)?;
        let lock_reason = braid_core::ports::worktree_lock_reason(&request.workspace_id);
        let mut moves: Vec<WorktreeMoveRecord> = Vec::new();
        let mut branch_renames: Vec<BranchRenameRecord> = Vec::new();
        let mut parent_moved = false;
        let result: Result<WorktreeRenameOutcome, GitError> = (|| {
            if parent_was_locked {
                unlock_checkout(&repository_root, &canonical)?;
            }
            for state in states.iter_mut() {
                if state.was_locked {
                    unlock_checkout(&state.main, &state.old_path)
                        .map_err(|error| with_submodule_context(&state.path, error))?;
                }
            }
            for &index in &staging_order {
                let state = &mut states[index];
                move_linked_worktree(&state.main, &state.old_path, &state.staging_path)
                    .map_err(|error| with_submodule_context(&state.path, error))?;
                moves.push(WorktreeMoveRecord {
                    runner: state.main.clone(),
                    from: state.old_path.clone(),
                    to: state.staging_path.clone(),
                });
            }
            move_linked_worktree(&repository_root, &canonical, &worktree_path)?;
            moves.push(WorktreeMoveRecord {
                runner: repository_root.clone(),
                from: canonical.clone(),
                to: worktree_path.clone(),
            });
            parent_moved = true;
            for &index in &final_order {
                let state = &mut states[index];
                move_linked_worktree(&state.main, &state.staging_path, &state.new_path)
                    .map_err(|error| with_submodule_context(&state.path, error))?;
                moves.push(WorktreeMoveRecord {
                    runner: state.main.clone(),
                    from: state.staging_path.clone(),
                    to: state.new_path.clone(),
                });
                state.moved_to_new = true;
            }
            let branch_args = args(&["branch", "-m", "--", &request.branch_name, &branch_name]);
            let output = git_capture(&repository_root, &branch_args)?;
            if !output.status.success() {
                return Err(GitError::git_unavailable(git_failure_message(
                    &branch_args,
                    &output,
                )));
            }
            branch_renames.push(BranchRenameRecord {
                runner: repository_root.clone(),
                from: request.branch_name.clone(),
                to: branch_name.clone(),
            });
            for state in states.iter_mut() {
                if !state.renames_branch {
                    continue;
                }
                let branch_args = args(&["branch", "-m", "--", &request.branch_name, &branch_name]);
                let output = git_capture(&state.main, &branch_args)
                    .map_err(|error| with_submodule_context(&state.path, error))?;
                if !output.status.success() {
                    return Err(GitError::git_unavailable(format!(
                        "submodule `{}`: {}",
                        state.path,
                        git_failure_message(&branch_args, &output)
                    )));
                }
                branch_renames.push(BranchRenameRecord {
                    runner: state.main.clone(),
                    from: request.branch_name.clone(),
                    to: branch_name.clone(),
                });
            }
            self.lock_checkout(&repository_root, &worktree_path, &lock_reason)?;
            for state in states.iter() {
                if state.was_locked {
                    self.lock_checkout(&state.main, &state.new_path, &lock_reason)
                        .map_err(|error| with_submodule_context(&state.path, error))?;
                }
            }
            Ok(WorktreeRenameOutcome {
                branch_name: branch_name.clone(),
                worktree_path: worktree_path.clone(),
            })
        })();
        match result {
            Ok(outcome) => {
                // Only remove the staging directory when it is empty, so no moved checkout is lost.
                let _ = std::fs::remove_dir(&staging);
                self.remember_repository(&request.project_id, &repository_root);
                Ok(outcome)
            }
            Err(error) => {
                let rollback = RenameRollback {
                    repository_root: &repository_root,
                    canonical: &canonical,
                    worktree_path: &worktree_path,
                    parent_was_locked,
                    parent_moved,
                    states: &states,
                    moves: &moves,
                    branch_renames: &branch_renames,
                    lock_reason: &lock_reason,
                };
                rollback_worktree_rename(self, &rollback);
                // A failed rollback can leave a moved submodule inside staging; never delete it.
                let _ = std::fs::remove_dir(&staging);
                Err(error)
            }
        }
    }

    async fn remove_worktree_inner(
        &self,
        project_id: &str,
        worktree_path: &Path,
        force: bool,
    ) -> Result<(), GitError> {
        let _guard = self.locks.acquire(project_id).await;
        self.validate_roots()?;
        if std::fs::symlink_metadata(worktree_path).is_err() {
            if let Some(repository_root) = self.repository_for(project_id)
                && crate::is_repository(&repository_root)
            {
                let common = common_dir(&repository_root)?;
                let main_root = main_checkout_root(&common)?;
                remove_linked_worktree_force(&main_root, worktree_path);
                for submodule in initialized_submodules(&main_root, &main_root)?
                    .into_iter()
                    .rev()
                {
                    let sub_worktree = worktree_path.join(&submodule.path);
                    if worktree_registration(&submodule.main, &sub_worktree)?.is_some()
                        || is_linked_worktree_of(&sub_worktree, &submodule.common)
                    {
                        remove_submodule_worktree_entry(&submodule, &sub_worktree, force)?;
                    }
                }
            }
            return Ok(());
        }
        let canonical = self.managed_guard(worktree_path)?;
        if managed_worktree_is_dirty(&canonical)? && !force {
            return Err(GitError::dirty_worktree(format!(
                "worktree has uncommitted changes: {}",
                canonical.display()
            )));
        }
        let common = common_dir(&canonical)?;
        let main_root = main_checkout_root(&common)?;
        // Submodule linked worktrees live inside the parent checkout, so they are removed first:
        // removing the parent would otherwise take their registrations' directories with it.
        self.remove_submodule_worktrees(&canonical, &main_root, force)
            .await?;
        // Braid locks every managed checkout, and Git refuses to remove a locked tree, so removal
        // releases the lock first. A tree that is not locked reports an error that is harmless.
        let _ = git_capture(&main_root, &unlock_args(&canonical));
        // Force is opt-in: an unforced removal of a clean tree must let Git validate the tree, and
        // a dirty tree was already refused above.
        let mut remove = args(&["worktree", "remove"]);
        if force {
            remove.push("--force".to_owned());
        }
        remove.push(canonical.to_string_lossy().into_owned());
        let output = git_capture(&main_root, &remove)?;
        if !output.status.success() {
            if force {
                if canonical.exists() {
                    std::fs::remove_dir_all(&canonical)?;
                }
                let _ = git_capture(&main_root, &args(&["worktree", "prune"]));
            } else {
                // Removing the submodule worktrees leaves their empty gitlink directories behind,
                // which Git's own cleanliness probe treats as modified. The managed clean check
                // above already passed, so force this removal instead of refusing a clean tree.
                let mut forced = args(&["worktree", "remove", "--force"]);
                forced.push(canonical.to_string_lossy().into_owned());
                let forced_output = git_capture(&main_root, &forced)?;
                if !forced_output.status.success() {
                    return Err(GitError::git_unavailable(git_failure_message(
                        &remove, &output,
                    )));
                }
                let _ = git_capture(&main_root, &args(&["worktree", "prune"]));
            }
        }
        if self.repository_for(project_id).is_none() {
            self.remember_repository(project_id, &main_root);
        }
        Ok(())
    }

    async fn remove_submodule_worktrees(
        &self,
        worktree_path: &Path,
        main_root: &Path,
        force: bool,
    ) -> Result<(), GitError> {
        let submodules = initialized_submodules(worktree_path, main_root)?;
        for submodule in submodules.iter().rev() {
            let sub_worktree = worktree_path.join(&submodule.path);
            if worktree_registration(&submodule.main, &sub_worktree)?.is_none()
                && !is_linked_worktree_of(&sub_worktree, &submodule.common)
            {
                continue;
            }
            // Removing nested submodule worktrees leaves placeholder gitlinks that Git treats as
            // modified in the parent submodule checkout, so those parents need a forced removal
            // after the recursive clean check above.
            let prefix = format!("{}/", submodule.path);
            let has_nested_children = submodules
                .iter()
                .any(|candidate| candidate.path.starts_with(&prefix));
            remove_submodule_worktree_entry(
                submodule,
                &sub_worktree,
                force || has_nested_children,
            )?;
        }
        Ok(())
    }

    async fn merge_worktree_inner(
        &self,
        request: WorktreeMergeRequest,
    ) -> Result<WorktreeMergeOutcome, GitError> {
        let _guard = self.locks.acquire(&request.project_id).await;
        self.validate_roots()?;
        validate_branch_name(&request.merge_target_branch)?;
        self.merge_worktree_locked(&request.worktree_path, &request.merge_target_branch)
            .await
    }

    /// Merge an Agent Team child worktree into the parent thread's explicit checkout.
    ///
    /// The child working tree is snapshotted on its own branch first so an uncommitted change
    /// still reaches the parent. The target may be the main checkout or the parent thread's own
    /// isolated worktree as long as it is checked out on the requested target branch.
    async fn merge_agent_team_worktree_inner(
        &self,
        request: AgentTeamWorktreeMergeRequest,
    ) -> Result<WorktreeMergeOutcome, GitError> {
        let _guard = self.locks.acquire(&request.project_id).await;
        self.validate_roots()?;
        validate_branch_name(&request.merge_target_branch)?;
        let source_path = request.worktree_path.canonicalize().map_err(|error| {
            GitError::not_found(format!(
                "worktree does not exist: {} ({error})",
                request.worktree_path.display()
            ))
        })?;
        let target_path = request
            .target_worktree_path
            .canonicalize()
            .map_err(|error| {
                GitError::not_found(format!(
                    "target worktree does not exist: {} ({error})",
                    request.target_worktree_path.display()
                ))
            })?;
        if source_path == target_path {
            return Err(GitError::validation(
                "source and target worktrees must be different checkouts",
            ));
        }
        let source_common = common_dir(&source_path)?;
        let target_common = common_dir(&target_path)?;
        if source_common != target_common {
            return Err(GitError::validation(
                "source and target worktrees belong to different repositories",
            ));
        }

        let source_ref = git_capture(&source_path, &args(&["symbolic-ref", "-q", "HEAD"]))?;
        let source_ref = String::from_utf8_lossy(&source_ref.stdout)
            .trim()
            .to_owned();
        let Some(source_branch) = source_ref.strip_prefix("refs/heads/").map(str::to_owned) else {
            return Err(GitError::invalid_state(
                "source worktree is not on a named branch",
            ));
        };

        if worktree_is_dirty(&source_path)? {
            let add = args(&["add", "-A"]);
            with_lock_retry(|| {
                let output = git_capture(&source_path, &add)?;
                if output.status.success() {
                    Ok(())
                } else {
                    Err(GitError::git_unavailable(git_failure_message(
                        &add, &output,
                    )))
                }
            })
            .await?;
            if index_has_changes(&source_path)? {
                let commit = args(&[
                    "-c",
                    "user.name=Braid",
                    "-c",
                    "user.email=braid@local",
                    "commit",
                    "-m",
                    "chore(agent_team): snapshot child run changes",
                ]);
                with_lock_retry(|| {
                    let output = git_capture(&source_path, &commit)?;
                    if output.status.success() {
                        Ok(())
                    } else {
                        Err(GitError::git_unavailable(git_failure_message(
                            &commit, &output,
                        )))
                    }
                })
                .await?;
            }
        }

        validate_agent_team_merge_target(&target_path, &request.merge_target_branch)?;

        let already_contained = git_succeeds(
            &source_path,
            &args(&[
                "merge-base",
                "--is-ancestor",
                source_branch.as_str(),
                request.merge_target_branch.as_str(),
            ]),
        );
        if already_contained {
            let merged_commit_sha = git_text(&target_path, &args(&["rev-parse", "HEAD"]))?;
            return Ok(WorktreeMergeOutcome { merged_commit_sha });
        }

        let merged_commit_sha = merge_branch_into_target(&target_path, &source_branch).await?;
        Ok(WorktreeMergeOutcome { merged_commit_sha })
    }

    /// Merge a worktree branch into a target branch while the caller holds the project lock.
    ///
    /// The source tree must be clean and the main checkout must already sit on the target branch
    /// with no operation in progress. A conflict is aborted before the error escapes and every
    /// submodule target branch this call moved is restored, so the main checkout keeps its
    /// pre-merge state and the source branch keeps only its own pre-call commits.
    async fn merge_worktree_locked(
        &self,
        worktree_path: &Path,
        merge_target_branch: &str,
    ) -> Result<WorktreeMergeOutcome, GitError> {
        let worktree_path = worktree_path.canonicalize().map_err(|error| {
            GitError::not_found(format!(
                "worktree does not exist: {} ({error})",
                worktree_path.display()
            ))
        })?;
        let common = common_dir(&worktree_path)?;
        let main_root = main_checkout_root(&common)?;

        if managed_worktree_is_dirty(&worktree_path)? {
            return Err(GitError::dirty_worktree(
                "source worktree has uncommitted changes",
            ));
        }

        validate_merge_target(&main_root, merge_target_branch)?;

        let source_ref = git_capture(&worktree_path, &args(&["symbolic-ref", "-q", "HEAD"]))?;
        let source_ref = String::from_utf8_lossy(&source_ref.stdout)
            .trim()
            .to_owned();
        let Some(source_branch) = source_ref.strip_prefix("refs/heads/") else {
            return Err(GitError::invalid_state(
                "source worktree is not on a named branch",
            ));
        };
        let source_branch = source_branch.to_owned();
        let saved_source_head = branch_head(&worktree_path, &source_branch);

        // Snapshot and validate every submodule target before anything moves. Integration,
        // pointer commit and the parent merge are one unit: a failure restores the submodule
        // target branches and the parent source branch to their pre-call commits.
        let snapshots = prepare_submodule_targets(
            &worktree_path,
            &main_root,
            &source_branch,
            merge_target_branch,
        )?;
        let result: Result<String, GitError> = async {
            let gitlink_updates = integrate_submodule_branches(&snapshots, &source_branch).await?;
            commit_submodule_gitlink_updates(&worktree_path, &gitlink_updates).await?;
            merge_branch_into_target(&main_root, &source_branch).await
        }
        .await;
        match result {
            Ok(merged_commit_sha) => Ok(WorktreeMergeOutcome { merged_commit_sha }),
            Err(error) => {
                let _ = git_capture(&main_root, &args(&["merge", "--abort"]));
                rollback_submodule_targets(&snapshots, true);
                if let Some(saved) = saved_source_head.as_deref() {
                    let _ = reset_worktree_hard(&worktree_path, saved);
                }
                Err(error)
            }
        }
    }

    /// Stage every working-tree change, commit it when the tree is dirty, then merge the branch.
    ///
    /// Both halves run under one project lock so another operation cannot slip between the commit
    /// and the merge. A failed merge leaves the commit in place; nothing removes either side.
    /// Submodule worktrees are committed first, their branches are integrated into their own
    /// target branches, and the resulting gitlinks are committed on the parent branch before the
    /// parent branch is merged.
    async fn finish_worktree_inner(
        &self,
        request: WorktreeFinishRequest,
    ) -> Result<WorktreeFinishOutcome, GitError> {
        let _guard = self.locks.acquire(&request.project_id).await;
        self.validate_roots()?;
        validate_branch_name(&request.merge_target_branch)?;
        let worktree_path = request.worktree_path.canonicalize().map_err(|error| {
            GitError::not_found(format!(
                "worktree does not exist: {} ({error})",
                request.worktree_path.display()
            ))
        })?;
        let common = common_dir(&worktree_path)?;
        let main_root = main_checkout_root(&common)?;

        let head_ref = git_capture(&worktree_path, &args(&["symbolic-ref", "-q", "HEAD"]))?;
        let head_text = String::from_utf8_lossy(&head_ref.stdout).trim().to_owned();
        let Some(parent_branch) = head_text.strip_prefix("refs/heads/").map(str::to_owned) else {
            return Err(GitError::invalid_state(
                "source worktree is not on a named branch",
            ));
        };
        let submodules = initialized_submodules(&worktree_path, &main_root)?;
        for submodule in &submodules {
            let sub_worktree = worktree_path.join(&submodule.path);
            if !is_linked_worktree_of(&sub_worktree, &submodule.common) {
                continue;
            }
            if checkout_branch(&sub_worktree).as_deref() != Some(parent_branch.as_str()) {
                return Err(GitError::invalid_state(format!(
                    "submodule `{}` worktree is not on {parent_branch}",
                    submodule.path
                )));
            }
            if worktree_is_dirty(&sub_worktree)? {
                let add = args(&["add", "-A"]);
                with_lock_retry(|| {
                    let output = git_capture(&sub_worktree, &add)?;
                    if output.status.success() {
                        Ok(())
                    } else {
                        Err(GitError::git_unavailable(format!(
                            "submodule `{}`: {}",
                            submodule.path,
                            git_failure_message(&add, &output)
                        )))
                    }
                })
                .await?;
                let mut commit = identity_overrides(&sub_worktree);
                commit.extend(args(&["commit", "-m", &request.message]));
                with_lock_retry(|| {
                    let output = git_capture(&sub_worktree, &commit)?;
                    if output.status.success() {
                        Ok(())
                    } else {
                        Err(GitError::git_unavailable(format!(
                            "submodule `{}`: {}",
                            submodule.path,
                            git_failure_message(&commit, &output)
                        )))
                    }
                })
                .await?;
            }
        }

        validate_merge_target(&main_root, &request.merge_target_branch)?;
        let snapshots = prepare_submodule_targets(
            &worktree_path,
            &main_root,
            &parent_branch,
            &request.merge_target_branch,
        )?;
        let commit_result: Result<Option<String>, GitError> = async {
            let gitlink_updates = integrate_submodule_branches(&snapshots, &parent_branch).await?;

            // Stage parent files only: untouched submodule pointers must never be staged by the
            // bulk add. Synchronized submodules are then applied explicitly as `160000` gitlinks.
            let mut add = args(&["add", "-A", "--", "."]);
            for submodule in &submodules {
                if submodule.parent_worktree == worktree_path {
                    add.push(format!(":(exclude,literal){}", submodule.local_path));
                }
            }
            with_lock_retry(|| {
                let output = git_capture(&worktree_path, &add)?;
                if output.status.success() {
                    Ok(())
                } else {
                    Err(GitError::git_unavailable(git_failure_message(
                        &add, &output,
                    )))
                }
            })
            .await?;
            for (path, sha) in &gitlink_updates {
                let update = args(&[
                    "update-index",
                    "--add",
                    "--cacheinfo",
                    "160000",
                    sha.as_str(),
                    path.as_str(),
                ]);
                with_lock_retry(|| {
                    let output = git_capture(&worktree_path, &update)?;
                    if output.status.success() {
                        Ok(())
                    } else {
                        Err(GitError::git_unavailable(git_failure_message(
                            &update, &output,
                        )))
                    }
                })
                .await?;
            }

            let commit_sha =
                if index_has_changes(&worktree_path)? || worktree_is_dirty(&worktree_path)? {
                    let mut commit = identity_overrides(&worktree_path);
                    commit.extend(args(&["commit", "-m", &request.message]));
                    with_lock_retry(|| {
                        let output = git_capture(&worktree_path, &commit)?;
                        if output.status.success() {
                            Ok(())
                        } else {
                            Err(GitError::git_unavailable(git_failure_message(
                                &commit, &output,
                            )))
                        }
                    })
                    .await?;
                    Some(git_text(&worktree_path, &args(&["rev-parse", "HEAD"]))?)
                } else {
                    None
                };
            Ok(commit_sha)
        }
        .await;
        let commit_sha = match commit_result {
            Ok(commit_sha) => commit_sha,
            Err(error) => {
                rollback_submodule_targets(&snapshots, true);
                return Err(error);
            }
        };

        match merge_branch_into_target(&main_root, &parent_branch).await {
            Ok(merged_commit_sha) => Ok(WorktreeFinishOutcome {
                commit_sha,
                merged_commit_sha,
            }),
            Err(error) => {
                // Finish keeps the parent commit it already created, but the submodule target
                // branches return to their pre-call commits so the main checkout stays clean.
                rollback_submodule_targets(&snapshots, false);
                Err(error)
            }
        }
    }
}

/// Merge a parent branch into the main checkout's target branch, aborting on conflict.
async fn merge_branch_into_target(
    main_root: &Path,
    source_branch: &str,
) -> Result<String, GitError> {
    let mut merge = identity_overrides(main_root);
    merge.extend(args(&["merge", "--no-ff", "--no-edit", source_branch]));
    let merge_result = with_lock_retry(|| {
        let output = git_capture(main_root, &merge)?;
        if output.status.success() {
            return Ok(());
        }
        // Git reports a conflicted merge on stdout and leaves stderr empty, so both the
        // classification and the surfaced detail read both streams.
        let mut message = git_failure_message(&merge, &output);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stdout = stdout.trim();
        if looks_like_conflict(&message) || looks_like_conflict(stdout) {
            if !stdout.is_empty() {
                message = format!("{message}: {stdout}");
            }
            Err(GitError::worktree_conflict(message))
        } else {
            Err(GitError::git_unavailable(message))
        }
    })
    .await;
    if let Err(error) = merge_result {
        let _ = git_capture(main_root, &args(&["merge", "--abort"]));
        return Err(error);
    }
    git_text(main_root, &args(&["rev-parse", "HEAD"]))
}

/// Validate that the main checkout is ready to receive a merge into `merge_target_branch`.
fn validate_merge_target(main_root: &Path, merge_target_branch: &str) -> Result<(), GitError> {
    let target_ref = format!("refs/heads/{merge_target_branch}");
    let verify = args(&[
        "rev-parse",
        "--verify",
        "--end-of-options",
        &format!("{target_ref}^{{commit}}"),
    ]);
    if !git_succeeds(main_root, &verify) {
        return Err(GitError::not_found(format!(
            "target branch does not exist: {merge_target_branch}"
        )));
    }

    let head_ref = git_capture(main_root, &args(&["symbolic-ref", "-q", "HEAD"]))?;
    let head_text = String::from_utf8_lossy(&head_ref.stdout).trim().to_owned();
    if !head_ref.status.success() || head_text != target_ref {
        return Err(GitError::invalid_state(format!(
            "main checkout is not on {merge_target_branch}"
        )));
    }

    if worktree_is_dirty(main_root)? || merge_in_progress(main_root)? {
        return Err(GitError::dirty_worktree(
            "main checkout is dirty or has an operation in progress",
        ));
    }
    Ok(())
}

/// Validate that an explicit target checkout is ready to receive an Agent Team merge.
///
/// Unlike [`validate_merge_target`], this accepts any linked or main checkout that sits on the
/// requested branch, so a parent thread running in its own isolated worktree can receive its
/// child's changes while the repository's main checkout stays on another branch.
fn validate_agent_team_merge_target(
    target_worktree: &Path,
    merge_target_branch: &str,
) -> Result<(), GitError> {
    let target_ref = format!("refs/heads/{merge_target_branch}");
    let verify = args(&[
        "rev-parse",
        "--verify",
        "--end-of-options",
        &format!("{target_ref}^{{commit}}"),
    ]);
    if !git_succeeds(target_worktree, &verify) {
        return Err(GitError::not_found(format!(
            "target branch does not exist: {merge_target_branch}"
        )));
    }

    let head_ref = git_capture(target_worktree, &args(&["symbolic-ref", "-q", "HEAD"]))?;
    let head_text = String::from_utf8_lossy(&head_ref.stdout).trim().to_owned();
    if !head_ref.status.success() || head_text != target_ref {
        return Err(GitError::invalid_state(format!(
            "target worktree is not on {merge_target_branch}"
        )));
    }

    if worktree_is_dirty(target_worktree)? || merge_in_progress(target_worktree)? {
        return Err(GitError::dirty_worktree(
            "target worktree is dirty or has an operation in progress",
        ));
    }
    Ok(())
}

/// Pre-integration state of one submodule target branch and its linked worktree branch.
struct SubmoduleTargetSnapshot {
    path: String,
    /// Immediate parent worktree whose index records this gitlink.
    parent_worktree: PathBuf,
    /// Gitlink path relative to the immediate parent worktree.
    local_path: String,
    /// Whether the immediate parent is the root checkout being finished or merged.
    root_parent: bool,
    main: PathBuf,
    worktree_path: PathBuf,
    target_branch: String,
    previous_target_head: String,
    previous_worktree_head: String,
    /// HEAD of the submodule main checkout before integration, whether attached or detached.
    previous_main_head: String,
}

/// Validate each candidate submodule main checkout and snapshot its branches before integration.
///
/// A detached submodule main checkout is normal after `git submodule update --init`, so it is
/// accepted and kept in sync through its detached HEAD. An attached checkout on an unrelated
/// branch is still refused so the operator's branch state is never changed. Untracked files are
/// allowed because real submodule checkouts keep tool output there.
fn prepare_submodule_targets(
    worktree_path: &Path,
    main_root: &Path,
    source_branch: &str,
    merge_target_branch: &str,
) -> Result<Vec<SubmoduleTargetSnapshot>, GitError> {
    let mut snapshots = Vec::new();
    for submodule in initialized_submodules(worktree_path, main_root)? {
        let sub_worktree = worktree_path.join(&submodule.path);
        if !is_linked_worktree_of(&sub_worktree, &submodule.common) {
            continue;
        }
        if checkout_branch(&sub_worktree).as_deref() != Some(source_branch) {
            continue;
        }
        let sub_target = if branch_head(&submodule.main, merge_target_branch).is_some() {
            merge_target_branch.to_owned()
        } else {
            repository_default_branch(&submodule.main)
                .map_err(|error| with_submodule_context(&submodule.path, error))?
                .ok_or_else(|| {
                    GitError::validation(format!(
                        "submodule `{}` has no local branch to use as a merge target",
                        submodule.path
                    ))
                })?
        };
        let previous_target_head = branch_head(&submodule.main, &sub_target).ok_or_else(|| {
            GitError::validation(format!(
                "submodule `{}` target branch `{sub_target}` does not exist",
                submodule.path
            ))
        })?;
        let previous_worktree_head =
            branch_head(&submodule.main, source_branch).ok_or_else(|| {
                GitError::invalid_state(format!(
                    "submodule `{}` branch `{source_branch}` does not exist",
                    submodule.path
                ))
            })?;
        let main_branch = checkout_branch(&submodule.main);
        let main_detached = main_branch.is_none();
        if let Some(branch) = main_branch.as_deref()
            && branch != sub_target
        {
            return Err(GitError::invalid_state(format!(
                "submodule `{}` main checkout is not on {sub_target}",
                submodule.path
            )));
        }
        let previous_main_head = if main_detached {
            git_text(
                &submodule.main,
                &args(&["rev-parse", "--verify", "HEAD^{commit}"]),
            )
            .map_err(|error| with_submodule_context(&submodule.path, error))?
        } else {
            previous_target_head.clone()
        };
        if merge_in_progress(&submodule.main)
            .map_err(|error| with_submodule_context(&submodule.path, error))?
        {
            return Err(GitError::dirty_worktree(format!(
                "submodule `{}` main checkout has an operation in progress",
                submodule.path
            )));
        }
        if worktree_tracked_is_dirty(&submodule.main)
            .map_err(|error| with_submodule_context(&submodule.path, error))?
        {
            return Err(GitError::dirty_worktree(format!(
                "submodule `{}` main checkout has uncommitted changes",
                submodule.path
            )));
        }
        snapshots.push(SubmoduleTargetSnapshot {
            path: submodule.path,
            root_parent: submodule.parent_worktree == worktree_path,
            parent_worktree: submodule.parent_worktree,
            local_path: submodule.local_path,
            main: submodule.main,
            worktree_path: sub_worktree,
            target_branch: sub_target,
            previous_target_head,
            previous_worktree_head,
            previous_main_head,
        });
    }
    Ok(snapshots)
}

/// Restore the snapshotted submodule target branches (and optionally their worktree branches).
fn rollback_submodule_targets(
    snapshots: &[SubmoduleTargetSnapshot],
    restore_worktree_branches: bool,
) {
    for snapshot in snapshots.iter().rev() {
        let target_ref = format!("refs/heads/{}", snapshot.target_branch);
        let _ = git_capture(
            &snapshot.main,
            &args(&["update-ref", &target_ref, &snapshot.previous_target_head]),
        );
        let _ = reset_worktree_hard(&snapshot.main, &snapshot.previous_main_head);
        if restore_worktree_branches {
            let _ = reset_worktree_hard(&snapshot.worktree_path, &snapshot.previous_worktree_head);
        }
    }
}

/// Create the merge commit of `source_branch` into `target_branch` without checking out either
/// branch, using Git's object-level merge. Conflicts leave the main checkout untouched.
fn merge_submodule_branch(
    sub_main: &Path,
    target_branch: &str,
    source_branch: &str,
    path: &str,
) -> Result<String, GitError> {
    let merge_tree = args(&["merge-tree", "--write-tree", target_branch, source_branch]);
    let output = git_capture(sub_main, &merge_tree)?;
    if !output.status.success() {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = stderr.trim();
        let detail = if detail.is_empty() {
            stdout.trim()
        } else {
            detail
        };
        if output.status.code() == Some(1) {
            return Err(GitError::worktree_conflict(format!(
                "submodule `{path}`: merge conflict: {detail}"
            )));
        }
        return Err(GitError::git_unavailable(format!(
            "submodule `{path}`: git merge-tree failed: {detail}"
        )));
    }
    let tree = String::from_utf8_lossy(&output.stdout)
        .lines()
        .next()
        .unwrap_or_default()
        .trim()
        .to_owned();
    if tree.is_empty() {
        return Err(GitError::git_unavailable(format!(
            "submodule `{path}`: git merge-tree returned no tree"
        )));
    }
    let message = format!("Merge branch '{source_branch}' into {target_branch}");
    let mut commit = identity_overrides(sub_main);
    commit.extend(args(&[
        "commit-tree",
        &tree,
        "-p",
        target_branch,
        "-p",
        source_branch,
        "-m",
        &message,
    ]));
    let output = git_capture(sub_main, &commit)?;
    if !output.status.success() {
        return Err(GitError::git_unavailable(format!(
            "submodule `{path}`: {}",
            git_failure_message(&commit, &output)
        )));
    }
    let merged = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if merged.is_empty() {
        return Err(GitError::git_unavailable(format!(
            "submodule `{path}`: git commit-tree returned no commit"
        )));
    }
    Ok(merged)
}

/// Point one target branch at its new commit and synchronize the main checkout with it.
fn apply_submodule_target(
    snapshot: &SubmoduleTargetSnapshot,
    new_target: &str,
) -> Result<(), GitError> {
    let target_ref = format!("refs/heads/{}", snapshot.target_branch);
    let update = args(&[
        "update-ref",
        &target_ref,
        new_target,
        &snapshot.previous_target_head,
    ]);
    let output = git_capture(&snapshot.main, &update)?;
    if !output.status.success() {
        return Err(GitError::git_unavailable(format!(
            "submodule `{}`: {}",
            snapshot.path,
            git_failure_message(&update, &output)
        )));
    }
    // Updating an attached target branch and a detached HEAD both refresh the checkout to the
    // merged tree; untracked files are preserved by reset --hard.
    reset_worktree_hard(&snapshot.main, new_target)
        .map_err(|error| with_submodule_context(&snapshot.path, error))?;
    // The source branch stays at the final merged commit so the worktree is clean and local
    // commits remain reachable from the submodule worktree branch.
    reset_worktree_hard(&snapshot.worktree_path, new_target)
        .map_err(|error| with_submodule_context(&snapshot.path, error))?;
    Ok(())
}

/// Commit a nested submodule's merged gitlink on its immediate parent submodule's source branch.
async fn commit_nested_submodule_pointer(
    snapshot: &SubmoduleTargetSnapshot,
    merged_target: &str,
) -> Result<(), GitError> {
    let update = args(&[
        "update-index",
        "--add",
        "--cacheinfo",
        "160000",
        merged_target,
        &snapshot.local_path,
    ]);
    let output = git_capture(&snapshot.parent_worktree, &update)?;
    if !output.status.success() {
        return Err(GitError::git_unavailable(format!(
            "submodule `{}`: {}",
            snapshot.path,
            git_failure_message(&update, &output)
        )));
    }
    if !index_has_changes(&snapshot.parent_worktree)? {
        return Ok(());
    }
    let mut commit = identity_overrides(&snapshot.parent_worktree);
    commit.extend(args(&["commit", "-m", "braid: update submodule pointers"]));
    with_lock_retry(|| {
        let output = git_capture(&snapshot.parent_worktree, &commit)?;
        if output.status.success() {
            Ok(())
        } else {
            Err(GitError::git_unavailable(format!(
                "submodule `{}`: {}",
                snapshot.path,
                git_failure_message(&commit, &output)
            )))
        }
    })
    .await?;
    Ok(())
}

/// Merge every prepared submodule branch that has work not already contained in its target.
///
/// Snapshots are supplied parent-first; integration runs deepest-first so a nested submodule's
/// merged pointer is committed on its parent submodule's source branch before that parent is
/// merged. An untouched submodule whose source branch is already contained in its target is left
/// alone and emits no parent gitlink update, so finishing a task never advances unrelated pointers.
async fn integrate_submodule_branches(
    snapshots: &[SubmoduleTargetSnapshot],
    source_branch: &str,
) -> Result<Vec<(String, String)>, GitError> {
    let mut updates = Vec::new();
    for snapshot in snapshots.iter().rev() {
        let sub_main = &snapshot.main;
        let sub_target = &snapshot.target_branch;
        if git_succeeds(
            sub_main,
            &args(&["merge-base", "--is-ancestor", source_branch, sub_target]),
        ) {
            continue;
        }
        let merged = merge_submodule_branch(sub_main, sub_target, source_branch, &snapshot.path)?;
        apply_submodule_target(snapshot, &merged)?;
        if snapshot.root_parent {
            updates.push((snapshot.path.clone(), merged));
        } else {
            commit_nested_submodule_pointer(snapshot, &merged).await?;
        }
    }
    Ok(updates)
}

/// Apply merged submodule gitlinks to the parent index and commit them on its source branch.
///
/// The commit is only created when the staged index differs from the parent `HEAD`, so a merge
/// whose submodules contributed nothing adds no synthetic parent commit.
async fn commit_submodule_gitlink_updates(
    worktree_path: &Path,
    updates: &[(String, String)],
) -> Result<Option<String>, GitError> {
    if updates.is_empty() {
        return Ok(None);
    }
    for (path, sha) in updates {
        let update = args(&[
            "update-index",
            "--add",
            "--cacheinfo",
            "160000",
            sha.as_str(),
            path.as_str(),
        ]);
        with_lock_retry(|| {
            let output = git_capture(worktree_path, &update)?;
            if output.status.success() {
                Ok(())
            } else {
                Err(GitError::git_unavailable(git_failure_message(
                    &update, &output,
                )))
            }
        })
        .await?;
    }
    if !index_has_changes(worktree_path)? {
        return Ok(None);
    }
    let mut commit = identity_overrides(worktree_path);
    commit.extend(args(&["commit", "-m", "braid: update submodule pointers"]));
    with_lock_retry(|| {
        let output = git_capture(worktree_path, &commit)?;
        if output.status.success() {
            Ok(())
        } else {
            Err(GitError::git_unavailable(git_failure_message(
                &commit, &output,
            )))
        }
    })
    .await?;
    Ok(Some(git_text(
        worktree_path,
        &args(&["rev-parse", "HEAD"]),
    )?))
}

/// Whether the checkout's index differs from its `HEAD` commit.
pub(crate) fn index_has_changes(dir: &Path) -> Result<bool, GitError> {
    let diff = args(&["diff", "--cached", "--quiet"]);
    let output = git_capture(dir, &diff)?;
    match output.status.code() {
        Some(0) => Ok(false),
        Some(1) => Ok(true),
        _ => Err(GitError::git_unavailable(git_failure_message(
            &diff, &output,
        ))),
    }
}

#[async_trait]
impl GitWorkspacePort for GitWorkspace {
    async fn create_worktree(
        &self,
        request: WorktreeRequest,
    ) -> Result<WorktreeCheckout, PortError> {
        Ok(self.create_worktree_inner(request).await?)
    }

    async fn materialize_worktree_bootstrap(
        &self,
        request: WorktreeBootstrapRequest,
    ) -> Result<WorktreeBootstrapOutcome, PortError> {
        Ok(crate::bootstrap::materialize(request).await?)
    }

    async fn reopen_worktree(
        &self,
        request: WorktreeReopenRequest,
    ) -> Result<WorktreeReopenOutcome, PortError> {
        Ok(self.reopen_worktree_inner(request).await?)
    }

    async fn rename_worktree(
        &self,
        request: WorktreeRenameRequest,
    ) -> Result<WorktreeRenameOutcome, PortError> {
        Ok(self.rename_worktree_inner(request).await?)
    }

    async fn remove_worktree(
        &self,
        project_id: &str,
        worktree_path: &Path,
        force: bool,
    ) -> Result<(), PortError> {
        Ok(self
            .remove_worktree_inner(project_id, worktree_path, force)
            .await?)
    }

    async fn ensure_worktree_locked(
        &self,
        project_id: &str,
        worktree_path: &Path,
        reason: &str,
    ) -> Result<(), PortError> {
        Ok(self
            .ensure_worktree_locked_inner(project_id, worktree_path, reason)
            .await?)
    }

    async fn merge_worktree(
        &self,
        request: WorktreeMergeRequest,
    ) -> Result<WorktreeMergeOutcome, PortError> {
        Ok(self.merge_worktree_inner(request).await?)
    }

    async fn merge_agent_team_worktree(
        &self,
        request: AgentTeamWorktreeMergeRequest,
    ) -> Result<WorktreeMergeOutcome, PortError> {
        Ok(self.merge_agent_team_worktree_inner(request).await?)
    }

    fn agent_team_review_mount_path(
        &self,
        repository_root: &Path,
        worker_id: &str,
    ) -> Result<PathBuf, PortError> {
        Ok(GitWorkspace::agent_team_review_mount_path(
            repository_root,
            worker_id,
        )?)
    }

    async fn agent_team_worktree_changed_files(
        &self,
        project_root: &Path,
        worktree_path: &Path,
        base_ref: Option<&str>,
    ) -> Result<Vec<ToolFileChange>, PortError> {
        Ok(
            GitWorkspace::agent_team_worktree_changed_files(project_root, worktree_path, base_ref)
                .await?,
        )
    }

    async fn agent_team_worktree_diff_stat(
        &self,
        project_root: &Path,
        worktree_path: &Path,
        base_ref: Option<&str>,
    ) -> Result<String, PortError> {
        Ok(
            GitWorkspace::agent_team_worktree_diff_stat(project_root, worktree_path, base_ref)
                .await?,
        )
    }

    async fn finish_worktree(
        &self,
        request: WorktreeFinishRequest,
    ) -> Result<WorktreeFinishOutcome, PortError> {
        Ok(self.finish_worktree_inner(request).await?)
    }

    async fn commit_workspace(
        &self,
        request: WorkspaceCommitRequest,
    ) -> Result<WorkspaceCommitOutcome, PortError> {
        Ok(self.commit_workspace_inner(request).await?)
    }

    async fn push_workspace(
        &self,
        request: WorkspacePushRequest,
    ) -> Result<WorkspacePushOutcome, PortError> {
        Ok(self.push_workspace_inner(request).await?)
    }

    async fn create_checkpoint(
        &self,
        request: CheckpointRequest,
    ) -> Result<CheckpointSnapshot, PortError> {
        Ok(checkpoint::create_checkpoint(self, request).await?)
    }

    async fn restore_checkpoint(
        &self,
        request: CheckpointRestoreRequest,
    ) -> Result<CheckpointRestoreOutcome, PortError> {
        Ok(checkpoint::restore_checkpoint(self, request).await?)
    }

    async fn delete_checkpoint(&self, request: CheckpointDeletion) -> Result<(), PortError> {
        Ok(checkpoint::delete_checkpoint(self, request).await?)
    }
}

/// Whether Git already holds a lock on one checkout.
///
/// The question is answered from `git worktree list --porcelain` instead of the failure text of
/// `git worktree lock`, because that text is localized by Git and would make the idempotent path
/// depend on the operator's locale.
fn checkout_branch(path: &Path) -> Option<String> {
    if !path.join(".git").exists() {
        return None;
    }
    let output = git_capture(path, &args(&["symbolic-ref", "--quiet", "--short", "HEAD"])).ok()?;
    if !output.status.success() {
        return None;
    }
    let branch = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (!branch.is_empty()).then_some(branch)
}

/// A worktree registration found by explicit path in `worktree list --porcelain`.
struct WorktreeRegistration {
    locked: bool,
}

/// Canonicalize a path whose leaf or ancestors may no longer exist.
fn canonicalize_allow_missing(path: &Path) -> PathBuf {
    if let Ok(canonical) = std::fs::canonicalize(path) {
        return canonical;
    }
    let mut missing = Vec::new();
    let mut current = path;
    while let Some(parent) = current.parent() {
        if let Some(name) = current.file_name() {
            missing.push(name.to_os_string());
        }
        if let Ok(canonical) = std::fs::canonicalize(parent) {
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

/// Find the registration for one worktree path, including missing directories.
fn worktree_registration(
    runner: &Path,
    worktree_path: &Path,
) -> Result<Option<WorktreeRegistration>, GitError> {
    let listing = git_text(runner, &args(&["worktree", "list", "--porcelain"]))?;
    let target = canonicalize_allow_missing(worktree_path);
    for block in listing.split("\n\n") {
        let mut listed_path: Option<PathBuf> = None;
        let mut locked = false;
        for line in block.lines() {
            if let Some(path) = line.strip_prefix("worktree ") {
                listed_path = Some(canonicalize_allow_missing(Path::new(path)));
            } else if line.starts_with("locked") {
                locked = true;
            }
        }
        if listed_path.as_deref() == Some(target.as_path()) {
            return Ok(Some(WorktreeRegistration { locked }));
        }
    }
    Ok(None)
}

fn checkout_is_locked(runner: &Path, worktree_path: &Path) -> Result<bool, GitError> {
    Ok(worktree_registration(runner, worktree_path)?.is_some_and(|entry| entry.locked))
}

/// Release the lock a managed checkout holds, so the host's own removal can proceed.
fn unlock_args(worktree_path: &Path) -> Vec<String> {
    let mut unlock = args(&["worktree", "unlock"]);
    unlock.push(
        canonicalize_allow_missing(worktree_path)
            .to_string_lossy()
            .into_owned(),
    );
    unlock
}

/// Unlock one checkout and classify a failed unlock as a Git failure.
fn unlock_checkout(runner: &Path, worktree_path: &Path) -> Result<(), GitError> {
    let unlock = unlock_args(worktree_path);
    let output = git_capture(runner, &unlock)?;
    if !output.status.success() {
        return Err(GitError::git_unavailable(git_failure_message(
            &unlock, &output,
        )));
    }
    Ok(())
}

/// Move one linked worktree, preserving the existing conflict classification.
fn move_linked_worktree(runner: &Path, from: &Path, to: &Path) -> Result<(), GitError> {
    let mut move_args = args(&["worktree", "move"]);
    move_args.push(from.to_string_lossy().into_owned());
    move_args.push(to.to_string_lossy().into_owned());
    let output = git_capture(runner, &move_args)?;
    if !output.status.success() {
        let message = git_failure_message(&move_args, &output);
        return Err(if looks_like_worktree_conflict(&message) {
            GitError::worktree_conflict(message)
        } else {
            GitError::git_unavailable(message)
        });
    }
    Ok(())
}

/// Whether a local branch ref exists in one repository.
fn local_branch_exists(runner: &Path, branch: &str) -> bool {
    git_succeeds(
        runner,
        &args(&[
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ]),
    )
}

/// Create a unique staging directory beside the target worktree's directory.
fn create_rename_staging_dir(parent: &Path) -> Result<PathBuf, GitError> {
    let pid = std::process::id();
    let mut attempt = 0u32;
    loop {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let candidate = parent.join(format!(".braid-rename-staging-{pid}-{stamp}-{attempt}"));
        match std::fs::create_dir(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                attempt += 1;
                if attempt > 1_000 {
                    return Err(error.into());
                }
            }
            Err(error) => return Err(error.into()),
        }
    }
}

/// Whether an initialized submodule path participates in the rename as a linked worktree.
///
/// A missing path or an existing empty placeholder directory is skipped without blocking. Any
/// other entry that is not a linked worktree of the submodule repository (a populated directory,
/// a foreign checkout, a file or a symlink) cannot be relocated with the parent and is refused.
fn submodule_moves_with_parent(
    old_path: &Path,
    submodule: &InitializedSubmodule,
) -> Result<bool, GitError> {
    if is_linked_worktree_of(old_path, &submodule.common) {
        return Ok(true);
    }
    let metadata = match std::fs::symlink_metadata(old_path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    if metadata.file_type().is_dir() {
        let mut entries = std::fs::read_dir(old_path)?;
        if entries.next().is_none() {
            return Ok(false);
        }
    }
    Err(GitError::worktree_conflict(format!(
        "submodule `{}` at {} is not a linked worktree and cannot move with the parent",
        submodule.path,
        old_path.display()
    )))
}

/// Inputs required to undo an interrupted worktree rename.
struct RenameRollback<'a> {
    repository_root: &'a Path,
    canonical: &'a Path,
    worktree_path: &'a Path,
    parent_was_locked: bool,
    parent_moved: bool,
    states: &'a [RenameSubmoduleState],
    moves: &'a [WorktreeMoveRecord],
    branch_renames: &'a [BranchRenameRecord],
    lock_reason: &'a str,
}

/// Undo every completed branch rename, worktree move and lock release after a failed rename.
///
/// Moves are undone in reverse through the exact recorded stack so nested submodule worktrees
/// return to their original parent paths before their ancestors move back.
fn rollback_worktree_rename(workspace: &GitWorkspace, rollback: &RenameRollback<'_>) {
    let RenameRollback {
        repository_root,
        canonical,
        worktree_path,
        parent_was_locked,
        parent_moved,
        states,
        moves,
        branch_renames,
        lock_reason,
    } = *rollback;
    for record in branch_renames.iter().rev() {
        let undo = args(&["branch", "-m", "--", &record.to, &record.from]);
        let _ = git_capture(&record.runner, &undo);
    }
    if parent_moved {
        let _ = git_capture(repository_root, &unlock_args(worktree_path));
    }
    for state in states {
        if state.moved_to_new {
            let _ = git_capture(&state.main, &unlock_args(&state.new_path));
        }
    }
    for record in moves.iter().rev() {
        let mut back = args(&["worktree", "move"]);
        back.push(record.to.to_string_lossy().into_owned());
        back.push(record.from.to_string_lossy().into_owned());
        let _ = git_capture(&record.runner, &back);
    }
    if parent_was_locked {
        let _ = workspace.lock_checkout(repository_root, canonical, lock_reason);
    }
    for state in states {
        if state.was_locked {
            let _ = workspace.lock_checkout(&state.main, &state.old_path, lock_reason);
        }
    }
}

/// Bound recursive submodule traversal so a malformed repository graph cannot recurse forever.
const MAX_SUBMODULE_DEPTH: usize = 16;

/// One initialized submodule linked from a parent checkout's gitlinks.
#[derive(Clone)]
pub(crate) struct InitializedSubmodule {
    /// Full path relative to the root worktree, using Git's `/` separators.
    pub(crate) path: String,
    /// Immediate parent worktree whose index records this gitlink.
    parent_worktree: PathBuf,
    /// Gitlink path relative to the immediate parent worktree.
    local_path: String,
    /// Main checkout of the submodule repository, used as the Git runner for its worktrees.
    pub(crate) main: PathBuf,
    /// Canonical common Git directory of the submodule repository.
    common: PathBuf,
}

/// One direct (non-recursive) initialized submodule of a checkout.
pub(crate) struct DirectSubmodule {
    pub(crate) path: String,
    pub(crate) main: PathBuf,
    pub(crate) common: PathBuf,
    /// Commit recorded by the gitlink in this checkout's index.
    pub(crate) gitlink: String,
}

/// One submodule worktree created by the current operation, for failure rollback.
struct CreatedSubmoduleWorktree {
    runner: PathBuf,
    worktree_path: PathBuf,
    branch: String,
    previous_branch: Option<String>,
}

/// Pre-rename state of one linked submodule worktree moved with its parent.
struct RenameSubmoduleState {
    /// Full path relative to the root worktree, using Git's `/` separators.
    path: String,
    main: PathBuf,
    old_path: PathBuf,
    new_path: PathBuf,
    staging_path: PathBuf,
    was_locked: bool,
    renames_branch: bool,
    moved_to_new: bool,
}

/// A completed `git worktree move` recorded so a failure can undo it in reverse order.
struct WorktreeMoveRecord {
    runner: PathBuf,
    from: PathBuf,
    to: PathBuf,
}

/// A completed `git branch -m` recorded so a failure can rename the branch back.
struct BranchRenameRecord {
    runner: PathBuf,
    from: String,
    to: String,
}

fn join_git_path(prefix: &str, local: &str) -> String {
    if prefix.is_empty() {
        local.to_owned()
    } else {
        format!("{prefix}/{local}")
    }
}

/// Read the direct initialized submodules of one checkout from its `160000` index entries.
///
/// The repository's main checkout is the only place a submodule repository can live, so each
/// gitlink path is resolved against `main_root`. Uninitialized submodules are skipped: their
/// directory has no `.git`, and its Git probe would otherwise resolve the parent repository.
pub(crate) fn direct_initialized_submodules(
    worktree: &Path,
    main_root: &Path,
) -> Result<Vec<DirectSubmodule>, GitError> {
    let listing = args(&["ls-files", "--stage", "-z"]);
    let output = git_capture(worktree, &listing)?;
    if !output.status.success() {
        return Err(GitError::git_unavailable(git_failure_message(
            &listing, &output,
        )));
    }
    let mut submodules = Vec::new();
    for entry in output.stdout.split(|byte| *byte == 0) {
        if entry.is_empty() {
            continue;
        }
        let text = String::from_utf8_lossy(entry);
        let Some((metadata, raw_path)) = text.split_once('\t') else {
            continue;
        };
        let mut fields = metadata.split_whitespace();
        let Some(mode) = fields.next() else {
            continue;
        };
        if mode != "160000" {
            continue;
        }
        let Some(gitlink) = fields.next() else {
            continue;
        };
        validate_submodule_path(raw_path)?;
        let main = main_root.join(raw_path);
        if !is_initialized_submodule_checkout(&main) {
            continue;
        }
        let common = common_dir(&main).map_err(|error| with_submodule_context(raw_path, error))?;
        submodules.push(DirectSubmodule {
            path: raw_path.to_owned(),
            main,
            common,
            gitlink: gitlink.to_owned(),
        });
    }
    Ok(submodules)
}

/// Read every initialized submodule worktree reachable from a parent checkout, recursively.
///
/// A nested submodule is only discovered when its parent submodule's linked worktree exists, so
/// stale empty placeholders are never expanded into child entries.
pub(crate) fn initialized_submodules(
    parent_worktree: &Path,
    super_main_root: &Path,
) -> Result<Vec<InitializedSubmodule>, GitError> {
    let mut submodules = Vec::new();
    collect_initialized_submodules(parent_worktree, super_main_root, "", 0, &mut submodules)?;
    Ok(submodules)
}

fn collect_initialized_submodules(
    worktree: &Path,
    main_root: &Path,
    prefix: &str,
    depth: usize,
    submodules: &mut Vec<InitializedSubmodule>,
) -> Result<(), GitError> {
    if depth > MAX_SUBMODULE_DEPTH {
        return Err(GitError::validation(format!(
            "submodule nesting exceeds {MAX_SUBMODULE_DEPTH} levels"
        )));
    }
    for submodule in direct_initialized_submodules(worktree, main_root)? {
        let full_path = join_git_path(prefix, &submodule.path);
        let sub_worktree = worktree.join(&submodule.path);
        let linked = is_linked_worktree_of(&sub_worktree, &submodule.common);
        submodules.push(InitializedSubmodule {
            path: full_path.clone(),
            parent_worktree: worktree.to_path_buf(),
            local_path: submodule.path.clone(),
            main: submodule.main.clone(),
            common: submodule.common,
        });
        if linked {
            collect_initialized_submodules(
                &sub_worktree,
                &submodule.main,
                &full_path,
                depth + 1,
                submodules,
            )?;
        }
    }
    Ok(())
}

/// Verify that the commit recorded by a gitlink exists in the submodule repository.
fn resolve_gitlink_commit(sub_main: &Path, gitlink: &str) -> Result<String, GitError> {
    let verify = args(&[
        "rev-parse",
        "--verify",
        "--quiet",
        "--end-of-options",
        &format!("{gitlink}^{{commit}}"),
    ]);
    if !git_succeeds(sub_main, &verify) {
        return Err(GitError::validation(format!(
            "recorded submodule commit `{gitlink}` is not available in {}",
            sub_main.display()
        )));
    }
    Ok(gitlink.to_owned())
}

/// Reject an absolute or traversal submodule path before it is joined to a checkout path.
fn validate_submodule_path(raw: &str) -> Result<(), GitError> {
    let path = Path::new(raw);
    let safe = !raw.is_empty()
        && !path.is_absolute()
        && path
            .components()
            .all(|component| matches!(component, Component::Normal(_)));
    if !safe {
        return Err(GitError::validation(format!(
            "unsafe submodule path in parent index: {raw:?}"
        )));
    }
    Ok(())
}

/// Whether the submodule main checkout really is an initialized independent repository.
///
/// Requiring its own `.git` entry prevents an empty placeholder directory inside the superproject
/// from being mistaken for a repository through Git's upward discovery.
fn is_initialized_submodule_checkout(main: &Path) -> bool {
    main.is_dir() && main.join(".git").exists() && crate::is_repository(main)
}

/// Resolve a local branch head to its commit sha, or `None` when the branch does not exist.
fn branch_head(dir: &Path, branch: &str) -> Option<String> {
    let verify = args(&[
        "rev-parse",
        "--verify",
        "--quiet",
        "--end-of-options",
        &format!("refs/heads/{branch}^{{commit}}"),
    ]);
    let output = git_capture(dir, &verify).ok()?;
    if !output.status.success() {
        return None;
    }
    let sha = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (!sha.is_empty()).then_some(sha)
}

/// Restore a branch ref after a failed creation: delete a new branch or reset a moved one.
fn restore_branch(dir: &Path, branch: &str, previous: Option<&str>) {
    let reference = format!("refs/heads/{branch}");
    match previous {
        Some(sha) => {
            let _ = git_capture(dir, &args(&["update-ref", &reference, sha]));
        }
        None => {
            let _ = git_capture(dir, &args(&["update-ref", "-d", &reference]));
        }
    }
}

/// Prepend the submodule path to an error without changing its wire classification.
fn with_submodule_context(sub_path: &str, error: GitError) -> GitError {
    GitError::new(
        error.code(),
        format!("submodule `{sub_path}`: {}", error.message()),
    )
}

/// Whether a checkout path is a linked worktree sharing the given repository common directory.
pub(crate) fn is_linked_worktree_of(worktree_path: &Path, main_common: &Path) -> bool {
    if !worktree_path.join(".git").exists() {
        return false;
    }
    matches!(common_dir(worktree_path), Ok(common) if common == main_common)
}

/// Remove one submodule worktree entry: a valid linked checkout honors `force`, while a stale
/// registration without a valid linked checkout is unlocked, removed if present and pruned.
fn remove_submodule_worktree_entry(
    submodule: &InitializedSubmodule,
    sub_worktree: &Path,
    force: bool,
) -> Result<(), GitError> {
    if !is_linked_worktree_of(sub_worktree, &submodule.common) {
        remove_linked_worktree_force(&submodule.main, sub_worktree);
        return Ok(());
    }
    remove_registered_submodule_worktree(submodule, sub_worktree, force)
}

/// Remove one registered submodule worktree, tolerating a missing directory whose registration
/// remains listed (including a previously locked one).
fn remove_registered_submodule_worktree(
    submodule: &InitializedSubmodule,
    sub_worktree: &Path,
    force: bool,
) -> Result<(), GitError> {
    let _ = git_capture(&submodule.main, &unlock_args(sub_worktree));
    let mut remove = args(&["worktree", "remove"]);
    if force {
        remove.push("--force".to_owned());
    }
    remove.push(sub_worktree.to_string_lossy().into_owned());
    let output = git_capture(&submodule.main, &remove)?;
    let mut failure = None;
    if !output.status.success() {
        let message = git_failure_message(&remove, &output);
        if force {
            if sub_worktree.exists() {
                let _ = std::fs::remove_dir_all(sub_worktree);
            }
        } else {
            let lowercase = message.to_ascii_lowercase();
            let submodule_refusal = lowercase.contains("working trees containing submodules")
                || lowercase.contains("submodules cannot be moved or removed");
            if submodule_refusal {
                // A nested submodule worktree was removed already, leaving an empty placeholder
                // gitlink that Git treats as modified. The recursive clean check already passed.
                let mut forced = args(&["worktree", "remove", "--force"]);
                forced.push(sub_worktree.to_string_lossy().into_owned());
                let forced_output = git_capture(&submodule.main, &forced)?;
                if !forced_output.status.success() && sub_worktree.exists() {
                    failure = Some(GitError::git_unavailable(format!(
                        "submodule `{}`: {}",
                        submodule.path,
                        git_failure_message(&forced, &forced_output)
                    )));
                }
            } else if sub_worktree.exists() {
                failure = Some(GitError::git_unavailable(format!(
                    "submodule `{}`: {message}",
                    submodule.path
                )));
            }
        }
    }
    let _ = git_capture(&submodule.main, &args(&["worktree", "prune"]));
    if let Some(error) = failure {
        return Err(error);
    }
    Ok(())
}

/// Move a clean linked checkout onto `commit`, updating its branch ref, index and files.
fn reset_worktree_hard(dir: &Path, commit: &str) -> Result<(), GitError> {
    let reset = args(&["reset", "--hard", commit]);
    let output = git_capture(dir, &reset)?;
    if !output.status.success() {
        return Err(GitError::git_unavailable(git_failure_message(
            &reset, &output,
        )));
    }
    Ok(())
}

/// Unlock and remove a linked worktree, falling back to directory removal and prune.
fn remove_linked_worktree_force(runner: &Path, worktree_path: &Path) {
    let _ = git_capture(runner, &unlock_args(worktree_path));
    let mut remove = args(&["worktree", "remove", "--force"]);
    remove.push(worktree_path.to_string_lossy().into_owned());
    let removed = git_capture(runner, &remove).is_ok_and(|output| output.status.success());
    if !removed && worktree_path.exists() {
        let _ = std::fs::remove_dir_all(worktree_path);
    }
    let _ = git_capture(runner, &args(&["worktree", "prune"]));
}

/// Undo submodule worktrees created by one failed call, newest first.
fn rollback_created_submodule_worktrees(created: &[CreatedSubmoduleWorktree]) {
    for item in created.iter().rev() {
        remove_linked_worktree_force(&item.runner, &item.worktree_path);
        restore_branch(&item.runner, &item.branch, item.previous_branch.as_deref());
    }
}

/// Whether a Git failure reports a worktree checkout conflict.
fn looks_like_worktree_conflict(message: &str) -> bool {
    let message = message.to_ascii_lowercase();
    message.contains("already checked out")
        || message.contains("is already used by worktree")
        || message.contains("already registered")
        || message.contains("missing but already registered")
        || message.contains("missing but locked worktree")
        || message.contains("working trees containing submodules cannot be moved or removed")
}

/// Whether a managed worktree or any of its initialized submodule worktrees has changes.
///
/// The parent check ignores submodule pointers so only real parent edits count; each submodule
/// worktree is then checked against its own repository. A foreign Git checkout or untracked
/// content at a submodule path counts as dirty so an unforced removal never deletes it.
fn managed_worktree_is_dirty(worktree_path: &Path) -> Result<bool, GitError> {
    if worktree_is_dirty(worktree_path)? {
        return Ok(true);
    }
    let common = common_dir(worktree_path)?;
    let main_root = main_checkout_root(&common)?;
    for submodule in initialized_submodules(worktree_path, &main_root)? {
        let sub_worktree = worktree_path.join(&submodule.path);
        if is_linked_worktree_of(&sub_worktree, &submodule.common) {
            if worktree_is_dirty(&sub_worktree)? {
                return Ok(true);
            }
        } else if submodule_path_has_foreign_content(&sub_worktree)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether a submodule path holds a foreign checkout or untracked content instead of a valid
/// linked worktree of its own repository.
fn submodule_path_has_foreign_content(path: &Path) -> Result<bool, GitError> {
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Ok(true);
    }
    if path.join(".git").exists() {
        return Ok(true);
    }
    Ok(std::fs::read_dir(path)?.next().is_some())
}

/// Whether a checked-out directory has tracked/index changes, allowing untracked files.
fn worktree_tracked_is_dirty(dir: &Path) -> Result<bool, GitError> {
    let status = args(&[
        "status",
        "--porcelain",
        "--untracked-files=no",
        "--ignore-submodules=all",
    ]);
    let output = git_capture(dir, &status)?;
    if !output.status.success() {
        return Err(GitError::git_unavailable(git_failure_message(
            &status, &output,
        )));
    }
    Ok(!output.stdout.is_empty())
}

/// Whether a checked-out directory has tracked or untracked changes, ignoring submodules.
pub(crate) fn worktree_is_dirty(dir: &Path) -> Result<bool, GitError> {
    let status = args(&["status", "--porcelain", "--ignore-submodules=all"]);
    let output = git_capture(dir, &status)?;
    if !output.status.success() {
        return Err(GitError::git_unavailable(git_failure_message(
            &status, &output,
        )));
    }
    Ok(!output.stdout.is_empty())
}

/// Whether the main checkout is in the middle of a merge, rebase, cherry-pick or revert.
pub(crate) fn merge_in_progress(main_root: &Path) -> Result<bool, GitError> {
    let git_dir = git_text(
        main_root,
        &args(&["rev-parse", "--path-format=absolute", "--git-dir"]),
    )?;
    let git_dir = PathBuf::from(git_dir);
    Ok([
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "rebase-merge",
        "rebase-apply",
    ]
    .iter()
    .any(|marker| git_dir.join(marker).exists()))
}

/// The canonical common Git directory, resolved against the checkout before canonicalizing.
pub(crate) fn common_dir(dir: &Path) -> Result<PathBuf, GitError> {
    let raw = git_text(
        dir,
        &args(&["rev-parse", "--path-format=absolute", "--git-common-dir"]),
    )?;
    let path = PathBuf::from(raw);
    let absolute = if path.is_absolute() {
        path
    } else {
        dir.join(path)
    };
    absolute.canonicalize().map_err(|error| {
        GitError::git_unavailable(format!("git common directory is not resolvable: {error}"))
    })
}

/// The working checkout that owns a common Git directory.
pub(crate) fn main_checkout_root(common: &Path) -> Result<PathBuf, GitError> {
    let Some(parent) = common.parent() else {
        return Err(GitError::git_unavailable(
            "git common directory has no parent checkout",
        ));
    };
    Ok(parent.to_path_buf())
}

/// Reject an empty, option-like or malformed branch name before it reaches Git arguments.
fn validate_branch_name(name: &str) -> Result<(), GitError> {
    let invalid = name.is_empty()
        || name.starts_with('-')
        || name.contains("..")
        || name.contains('\0')
        || name.contains("@{")
        || name.ends_with(".lock")
        || name.chars().any(|character| {
            character.is_control()
                || character.is_whitespace()
                || matches!(character, '~' | '^' | ':' | '?' | '*' | '[' | '\\')
        });
    if invalid {
        return Err(GitError::validation(format!(
            "invalid merge target branch: {name:?}"
        )));
    }
    Ok(())
}

fn looks_like_conflict(message: &str) -> bool {
    let message = message.to_ascii_lowercase();
    message.contains("conflict")
        || message.contains("automatic merge failed")
        || message.contains("would be overwritten")
}

/// Derive the branch and managed directory name for one worktree request identifier.
///
/// A request id built from `AGENT_TEAM_WORKTREE_ID_PREFIX` and a worker id selects the Agent Team
/// worker namespace (`braid/agent-team-<worker_id>`); every other id keeps the thread placeholder
/// naming.
fn managed_worktree_names(request_id: &str) -> Result<(String, String), GitError> {
    let branch_name =
        match request_id.strip_prefix(braid_core::ports::AGENT_TEAM_WORKTREE_ID_PREFIX) {
            Some(worker_id) => GitWorkspace::agent_team_worktree_branch_name(worker_id)?,
            None => {
                let _ = thread_ref_component(request_id)?;
                placeholder_branch_name(request_id)
            }
        };
    let directory_base = worktree_directory_name(&branch_name);
    Ok((branch_name, directory_base))
}

impl GitWorkspace {
    /// Deterministic branch name for one Agent Team worker's isolated worktree.
    ///
    /// The worker id is validated as a Git-ref-safe component instead of being sanitized, so every
    /// derived branch maps back to exactly one worker.
    pub fn agent_team_worktree_branch_name(worker_id: &str) -> Result<String, GitError> {
        let worker_id = thread_ref_component(worker_id)?;
        Ok(format!("braid/agent-team-{worker_id}"))
    }

    /// Resolve the existing worktree path of an Agent Team worker for read-only review mounting.
    ///
    /// The lookup is read-only: it lists registrations through `git worktree list --porcelain` and
    /// returns the checkout mounted on the worker's branch, without creating, merging, unlocking or
    /// otherwise mutating any checkout. An absent worker worktree is reported as not found so the
    /// runtime can fall back or fail the review mount explicitly.
    pub fn agent_team_review_mount_path(
        repository_root: &Path,
        worker_id: &str,
    ) -> Result<PathBuf, GitError> {
        let branch = Self::agent_team_worktree_branch_name(worker_id)?;
        let repository_root = repository_root.canonicalize().map_err(|error| {
            GitError::git_unavailable(format!(
                "repository root is not usable: {} ({error})",
                repository_root.display()
            ))
        })?;
        if !crate::is_repository(&repository_root) {
            return Err(GitError::git_unavailable(format!(
                "project root is not a Git repository: {}",
                repository_root.display()
            )));
        }
        let mounted = worktree_path_for_branch(&repository_root, &branch)?.ok_or_else(|| {
            GitError::not_found(format!(
                "no mounted Agent Team worktree for worker `{worker_id}` on branch `{branch}`"
            ))
        })?;
        let canonical = mounted.canonicalize().map_err(|error| {
            GitError::not_found(format!(
                "Agent Team worktree path is not usable: {} ({error})",
                mounted.display()
            ))
        })?;
        let common = common_dir(&repository_root)?;
        let main_root = main_checkout_root(&common)?;
        if canonical == main_root || !is_linked_worktree_of(&canonical, &common) {
            return Err(GitError::invalid_state(format!(
                "branch `{branch}` is not mounted in a linked worktree: {}",
                canonical.display()
            )));
        }
        Ok(canonical)
    }

    /// Build deterministic per-file changed-file evidence for a worker worktree against a base.
    ///
    /// The comparison covers committed, staged, working-tree and untracked changes through the
    /// shared diff engine, with files sorted by path so the persisted `changed_files` vector is
    /// stable across reads.
    pub async fn agent_team_worktree_changed_files(
        project_root: &Path,
        worktree_path: &Path,
        base_ref: Option<&str>,
    ) -> Result<Vec<ToolFileChange>, GitError> {
        let page = agent_team_worktree_diff_page(project_root, worktree_path, base_ref).await?;
        let mut changed: Vec<ToolFileChange> = page
            .files
            .into_iter()
            .map(|file| ToolFileChange {
                path: file.path,
                additions: Some(file.additions),
                deletions: Some(file.deletions),
                diff: None,
                is_new: None,
                edit_count: None,
            })
            .collect();
        changed.sort_by(|left, right| left.path.cmp(&right.path));
        Ok(changed)
    }

    /// Summarize a worker worktree diff as deterministic `git diff --stat` text against a base.
    ///
    /// The rendering uses the same diff engine as the review surface, including untracked files and
    /// initialized submodule changes, and ignores terminal width, color and locale configuration so
    /// the injected reviewer context is identical for the same repository state.
    pub async fn agent_team_worktree_diff_stat(
        project_root: &Path,
        worktree_path: &Path,
        base_ref: Option<&str>,
    ) -> Result<String, GitError> {
        let page = agent_team_worktree_diff_page(project_root, worktree_path, base_ref).await?;
        Ok(render_worktree_diff_stat(
            &page.files,
            page.total_additions.unwrap_or(0),
            page.total_deletions.unwrap_or(0),
        ))
    }
}

async fn agent_team_worktree_diff_page(
    project_root: &Path,
    worktree_path: &Path,
    base_ref: Option<&str>,
) -> Result<braid_protocol::http::PaginatedDiffResponse, GitError> {
    worktree_diff(WorktreeDiffRequest {
        project_root: project_root.to_path_buf(),
        worktree_path: worktree_path.to_path_buf(),
        base_ref: base_ref.map(str::to_owned),
        file_path: None,
        limit: None,
        cursor: 0,
        include_patches: false,
    })
    .await
}

/// Find the path of the linked worktree currently checked out on one local branch.
fn worktree_path_for_branch(
    repository_root: &Path,
    branch: &str,
) -> Result<Option<PathBuf>, GitError> {
    let listing = git_text(repository_root, &args(&["worktree", "list", "--porcelain"]))?;
    let expected = format!("refs/heads/{branch}");
    for block in listing.split("\n\n") {
        let mut path: Option<PathBuf> = None;
        let mut block_branch: Option<&str> = None;
        for line in block.lines() {
            if let Some(listed) = line.strip_prefix("worktree ") {
                path = Some(PathBuf::from(listed));
            } else if let Some(listed) = line.strip_prefix("branch ") {
                block_branch = Some(listed.trim());
            }
        }
        if block_branch == Some(expected.as_str()) {
            return Ok(path);
        }
    }
    Ok(None)
}

/// Render a deterministic `git diff --stat`-shaped summary for sorted diff file summaries.
fn render_worktree_diff_stat(
    files: &[DiffFileSummary],
    total_additions: u32,
    total_deletions: u32,
) -> String {
    if files.is_empty() {
        return String::new();
    }
    let path_width = files
        .iter()
        .map(|file| file.path.chars().count())
        .max()
        .unwrap_or(0);
    let max_file_changes = files
        .iter()
        .map(|file| file.additions.saturating_add(file.deletions))
        .max()
        .unwrap_or(0);
    let count_width = decimal_width(max_file_changes);
    const DEFAULT_STAT_WIDTH: usize = 80;
    let fixed = 1 + path_width + 3 + count_width + 1;
    let graph_width = DEFAULT_STAT_WIDTH.saturating_sub(fixed).max(1);
    let mut lines = Vec::with_capacity(files.len() + 1);
    for file in files {
        let changes = file.additions.saturating_add(file.deletions);
        let (plus, minus) = if max_file_changes as usize <= graph_width {
            (file.additions as usize, file.deletions as usize)
        } else {
            let scaled = |count: u32| -> usize {
                if count == 0 {
                    0
                } else {
                    let numerator = u64::from(count) * graph_width as u64;
                    let denominator = u64::from(max_file_changes);
                    (numerator.div_ceil(denominator) as usize).max(1)
                }
            };
            (scaled(file.additions), scaled(file.deletions))
        };
        let graph = format!("{}{}", "+".repeat(plus), "-".repeat(minus));
        lines.push(format!(
            " {:<path_width$} | {:>count_width$} {}",
            file.path, changes, graph
        ));
    }
    let mut summary = format!(
        " {} {} changed",
        files.len(),
        if files.len() == 1 { "file" } else { "files" }
    );
    let mut details = Vec::new();
    if total_additions > 0 {
        details.push(format!(
            "{} insertion{}(+)",
            total_additions,
            if total_additions == 1 { "" } else { "s" }
        ));
    }
    if total_deletions > 0 {
        details.push(format!(
            "{} deletion{}(-)",
            total_deletions,
            if total_deletions == 1 { "" } else { "s" }
        ));
    }
    if !details.is_empty() {
        summary.push_str(", ");
        summary.push_str(&details.join(", "));
    }
    lines.push(summary);
    lines.join("\n")
}

fn decimal_width(value: u32) -> usize {
    if value == 0 {
        1
    } else {
        let mut digits = 0usize;
        let mut remaining = value;
        while remaining > 0 {
            digits += 1;
            remaining /= 10;
        }
        digits
    }
}

/// The diff result of one child worktree, read through the shared diff engine.
///
/// `base_ref` compares the checkout, including its committed and uncommitted changes, against a
/// base branch; omitting it reads the working tree against `HEAD` plus untracked files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeDiffRequest {
    /// Shared project repository root.
    pub project_root: PathBuf,
    /// Isolated child worktree to read.
    pub worktree_path: PathBuf,
    /// Base branch or commit the checkout is compared against.
    pub base_ref: Option<String>,
    /// Restrict the diff to one relative path.
    pub file_path: Option<String>,
    /// Maximum files in one response.
    pub limit: Option<u32>,
    /// Zero-based file offset.
    pub cursor: u64,
    /// Whether to render unified patches beside the file summaries.
    pub include_patches: bool,
}

/// Read a child worktree's diff through the existing [`crate::diff::GitDiffService`] engine.
pub async fn worktree_diff(
    request: WorktreeDiffRequest,
) -> Result<braid_protocol::http::PaginatedDiffResponse, GitError> {
    crate::diff::GitDiffService::new()
        .diff(crate::diff::DiffRequest {
            project_root: request.project_root,
            worktree_path: Some(request.worktree_path),
            base_ref: request.base_ref,
            checkpoint_ref: None,
            file_path: request.file_path,
            limit: request.limit,
            cursor: request.cursor,
            include_patches: request.include_patches,
        })
        .await
}

/// Validate a raw worktree identifier and return it as the ref component shared by every derived name.
///
/// The id is embedded verbatim in both the branch and the managed directory, so it must already
/// be a safe Git-ref and path component: a value that needs sanitizing, truncation or a digest is
/// rejected instead of silently renamed.
fn thread_ref_component(id: &str) -> Result<&str, GitError> {
    let valid = !id.is_empty()
        && id.len() <= 128
        && !id.starts_with('-')
        && !id.starts_with('.')
        && !id.ends_with('.')
        && !id.ends_with(".lock")
        && !id.contains("..")
        && id.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.')
        });
    if !valid {
        return Err(GitError::validation(format!(
            "invalid id for a managed worktree name: {id:?}"
        )));
    }
    Ok(id)
}
