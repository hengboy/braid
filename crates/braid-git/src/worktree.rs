//! External worktree creation, removal and merge lifecycle.
//!
//! A workspace lives at `{worktrees_root}/{repo_name}/{directory_prefix}-{hash16}`. The hash binds
//! the directory to the repository's canonical common Git directory and the generated branch, so
//! two repositories that share a basename still receive distinct managed directories.
//!
//! Every managed checkout is `git worktree lock`ed for as long as Braid owns it. Git then refuses
//! an external `git worktree remove`, even with `--force`, and only `remove_worktree` releases the
//! lock, so a concurrent cleanup cannot pull the directory out from under a running turn.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

use async_trait::async_trait;
use braid_core::ports::{
    CheckpointDeletion, CheckpointRequest, CheckpointRestoreOutcome, CheckpointRestoreRequest,
    CheckpointSnapshot, GitWorkspacePort, PortError, WorktreeCheckout, WorktreeFinishOutcome,
    WorktreeFinishRequest, WorktreeMergeOutcome, WorktreeMergeRequest, WorktreeReopenOutcome,
    WorktreeReopenRequest, WorktreeRequest,
};
use sha2::{Digest, Sha256};

use crate::checkpoint;
use crate::error::GitError;
use crate::lock::{RepoLock, with_lock_retry};
use crate::{args, git_capture, git_failure_message, git_succeeds, git_text, identity_overrides};

/// Configuration for the managed worktree root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitWorkspaceConfig {
    /// Root directory that holds every managed repository directory.
    pub worktrees_root: PathBuf,
    /// Roots used by earlier configurations; still recognized for guarded removal.
    pub previous_worktrees_roots: Vec<PathBuf>,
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
        let mut repositories = self
            .repositories
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        repositories.insert(project_id.to_owned(), repository_root.to_path_buf());
    }

    /// The shared repository recorded for a project.
    pub(crate) fn repository_for(&self, project_id: &str) -> Option<PathBuf> {
        self.repositories
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(project_id)
            .cloned()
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
        self.lock_checkout(&main_root, &canonical, reason)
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
        let common_dir = common_dir(&repository_root)?;
        // The branch carries one `braid/` namespace and one short thread identifier; the title
        // only supplies the human-readable slug, so a raw title never breaks the ref name.
        let branch_name = format!(
            "braid/{}-{}",
            sanitize_slug(&request.branch_prefix),
            short_id(&request.thread_id)
        );
        let hash = hash16(&common_dir, &branch_name);
        let directory_prefix = directory_prefix(&branch_name);
        let parent = self.config.worktrees_root.join(&repo_name);
        std::fs::create_dir_all(&parent)?;

        let mut suffix = 1u32;
        let worktree_path = loop {
            let name = if suffix == 1 {
                format!("{directory_prefix}-{hash}")
            } else {
                format!("{directory_prefix}-{hash}-{suffix}")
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

        let mut add = args(&["worktree", "add", "-B", &branch_name]);
        add.push(worktree_path.to_string_lossy().into_owned());
        add.push(request.base_branch.clone());
        let output = git_capture(&repository_root, &add)?;
        if !output.status.success() {
            return Err(GitError::git_unavailable(git_failure_message(
                &add, &output,
            )));
        }
        // Lock the checkout before it is announced, so the workspace is never observable to an
        // external cleanup as an unlocked tree. A lock that cannot be set fails the creation and
        // removes the fresh checkout instead of leaving an unprotected managed directory behind.
        if let Err(error) = self.lock_checkout(
            &repository_root,
            &worktree_path,
            &braid_core::ports::worktree_lock_reason(&request.workspace_id),
        ) {
            let mut discard = args(&["worktree", "remove", "--force"]);
            discard.push(worktree_path.to_string_lossy().into_owned());
            let _ = git_capture(&repository_root, &discard);
            return Err(error);
        }
        self.remember_repository(&request.project_id, &repository_root);

        Ok(WorktreeCheckout {
            branch_name,
            worktree_path,
        })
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
                self.lock_checkout(
                    &repository_root,
                    &worktree_path,
                    &braid_core::ports::worktree_lock_reason(&request.workspace_id),
                )?;
                self.remember_repository(&request.project_id, &repository_root);
                return Ok(WorktreeReopenOutcome {
                    branch_name: request.branch_name,
                    worktree_path,
                    branch_recreated: false,
                    branch_integrated,
                    created: false,
                });
            }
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
            if message.contains("already checked out")
                || message.contains("is already used by worktree")
                || message.contains("already registered")
                || message.contains("is a missing but already registered")
            {
                return Err(GitError::worktree_conflict(message));
            }
            return Err(GitError::git_unavailable(message));
        }
        // Lock before announcing the checkout, exactly like creation.
        if let Err(error) = self.lock_checkout(
            &repository_root,
            &worktree_path,
            &braid_core::ports::worktree_lock_reason(&request.workspace_id),
        ) {
            let mut discard = args(&["worktree", "remove", "--force"]);
            discard.push(worktree_path.to_string_lossy().into_owned());
            let _ = git_capture(&repository_root, &discard);
            return Err(error);
        }
        self.remember_repository(&request.project_id, &repository_root);

        Ok(WorktreeReopenOutcome {
            branch_name: request.branch_name,
            worktree_path,
            branch_recreated: !branch_exists,
            branch_integrated,
            created: true,
        })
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
            return Ok(());
        }
        let canonical = self.managed_guard(worktree_path)?;
        if worktree_is_dirty(&canonical)? && !force {
            return Err(GitError::dirty_worktree(format!(
                "worktree has uncommitted changes: {}",
                canonical.display()
            )));
        }
        let common = common_dir(&canonical)?;
        let main_root = main_checkout_root(&common)?;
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
            if !force {
                return Err(GitError::git_unavailable(git_failure_message(
                    &remove, &output,
                )));
            }
            std::fs::remove_dir_all(&canonical)?;
        }
        if self.repository_for(project_id).is_none() {
            self.remember_repository(project_id, &main_root);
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

    /// Merge a worktree branch into a target branch while the caller holds the project lock.
    ///
    /// The source tree must be clean and the main checkout must already sit on the target branch
    /// with no operation in progress. A conflict is aborted before the error escapes, so the main
    /// checkout keeps its pre-merge state and the source branch keeps its commits.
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

        if worktree_is_dirty(&worktree_path)? {
            return Err(GitError::dirty_worktree(
                "source worktree has uncommitted changes",
            ));
        }

        let target_ref = format!("refs/heads/{merge_target_branch}");
        let verify = args(&[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{target_ref}^{{commit}}"),
        ]);
        if !git_succeeds(&main_root, &verify) {
            return Err(GitError::not_found(format!(
                "target branch does not exist: {merge_target_branch}"
            )));
        }

        let head_ref = git_capture(&main_root, &args(&["symbolic-ref", "-q", "HEAD"]))?;
        let head_text = String::from_utf8_lossy(&head_ref.stdout).trim().to_owned();
        if !head_ref.status.success() || head_text != target_ref {
            return Err(GitError::invalid_state(format!(
                "main checkout is not on {merge_target_branch}"
            )));
        }

        if worktree_is_dirty(&main_root)? || merge_in_progress(&main_root)? {
            return Err(GitError::dirty_worktree(
                "main checkout is dirty or has an operation in progress",
            ));
        }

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

        let mut merge = identity_overrides(&main_root);
        merge.extend(args(&["merge", "--no-ff", "--no-edit", &source_branch]));
        let merge_result = with_lock_retry(|| {
            let output = git_capture(&main_root, &merge)?;
            if output.status.success() {
                return Ok(());
            }
            let message = git_failure_message(&merge, &output);
            if looks_like_conflict(&message) {
                Err(GitError::worktree_conflict(message))
            } else {
                Err(GitError::git_unavailable(message))
            }
        })
        .await;

        if let Err(error) = merge_result {
            let _ = git_capture(&main_root, &args(&["merge", "--abort"]));
            return Err(error);
        }

        let merged_commit_sha = git_text(&main_root, &args(&["rev-parse", "HEAD"]))?;
        Ok(WorktreeMergeOutcome { merged_commit_sha })
    }

    /// Stage every working-tree change, commit it when the tree is dirty, then merge the branch.
    ///
    /// Both halves run under one project lock so another operation cannot slip between the commit
    /// and the merge. A failed merge leaves the commit in place; nothing removes either side.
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

        let commit_sha = if worktree_is_dirty(&worktree_path)? {
            let add = args(&["add", "-A"]);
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

        let merged = self
            .merge_worktree_locked(&worktree_path, &request.merge_target_branch)
            .await?;
        Ok(WorktreeFinishOutcome {
            commit_sha,
            merged_commit_sha: merged.merged_commit_sha,
        })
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

    async fn reopen_worktree(
        &self,
        request: WorktreeReopenRequest,
    ) -> Result<WorktreeReopenOutcome, PortError> {
        Ok(self.reopen_worktree_inner(request).await?)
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

    async fn finish_worktree(
        &self,
        request: WorktreeFinishRequest,
    ) -> Result<WorktreeFinishOutcome, PortError> {
        Ok(self.finish_worktree_inner(request).await?)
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

fn checkout_is_locked(runner: &Path, worktree_path: &Path) -> Result<bool, GitError> {
    let listing = git_text(runner, &args(&["worktree", "list", "--porcelain"]))?;
    let target =
        std::fs::canonicalize(worktree_path).unwrap_or_else(|_| worktree_path.to_path_buf());
    for block in listing.split("\n\n") {
        let mut listed_path: Option<PathBuf> = None;
        let mut locked = false;
        for line in block.lines() {
            if let Some(path) = line.strip_prefix("worktree ") {
                let listed = Path::new(path);
                listed_path =
                    Some(std::fs::canonicalize(listed).unwrap_or_else(|_| listed.to_path_buf()));
            } else if line.starts_with("locked") {
                locked = true;
            }
        }
        if listed_path.as_deref() == Some(target.as_path()) {
            return Ok(locked);
        }
    }
    Ok(false)
}

/// Release the lock a managed checkout holds, so the host's own removal can proceed.
fn unlock_args(worktree_path: &Path) -> Vec<String> {
    let mut unlock = args(&["worktree", "unlock"]);
    unlock.push(worktree_path.to_string_lossy().into_owned());
    unlock
}

/// Whether a checked-out directory has tracked or untracked changes.
pub(crate) fn worktree_is_dirty(dir: &Path) -> Result<bool, GitError> {
    let output = git_capture(dir, &args(&["status", "--porcelain"]))?;
    if !output.status.success() {
        return Err(GitError::git_unavailable(git_failure_message(
            &args(&["status", "--porcelain"]),
            &output,
        )));
    }
    Ok(!output.stdout.is_empty())
}

/// Whether the main checkout is in the middle of a merge, rebase, cherry-pick or revert.
fn merge_in_progress(main_root: &Path) -> Result<bool, GitError> {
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

/// Short, collision-resistant suffix that binds a branch to one full thread identifier.
///
/// A UUIDv7 minted in the same instant shares a long prefix with its siblings, so a prefix-based
/// identifier would collapse concurrent threads onto the same branch. The digest depends on the
/// whole identifier and keeps the suffix lowercase hex.
fn short_id(thread_id: &str) -> String {
    let digest = Sha256::digest(thread_id.as_bytes());
    hex_lower(&digest).chars().take(8).collect()
}

/// Managed directory prefix derived from the branch name it belongs to.
///
/// The branch namespace survives because the `braid-` prefix is disclosed by the replacement, and
/// truncation is applied on a UTF-8 boundary so a multi-byte title never yields an invalid name.
fn directory_prefix(branch_name: &str) -> String {
    truncate_edge(&truncate_utf8(&branch_name.replace('/', "-"), 23))
}

fn hash16(common_dir: &Path, branch_name: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(common_dir.to_string_lossy().as_bytes());
    hasher.update([0u8]);
    hasher.update(branch_name.as_bytes());
    hex_lower(&hasher.finalize()).chars().take(16).collect()
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        output.push_str(&format!("{byte:02x}"));
    }
    output
}

/// Turn a user-supplied prefix into a Git-ref-safe slug.
fn sanitize_slug(input: &str) -> String {
    let lowered = input.to_lowercase();
    let mut output = String::with_capacity(lowered.len());
    let mut previous_dash = false;
    for character in lowered.chars() {
        let kept =
            character.is_alphanumeric() || character == '-' || character == '_' || character == '.';
        let character = if kept { character } else { '-' };
        if character == '-' {
            if previous_dash {
                continue;
            }
            previous_dash = true;
        } else {
            previous_dash = false;
        }
        output.push(character);
    }
    while output.contains("..") {
        output = output.replace("..", "-");
    }
    let trimmed = output.trim_matches(|character| character == '-' || character == '.');
    let mut trimmed = trimmed.to_owned();
    while trimmed.ends_with(".lock") {
        trimmed.truncate(trimmed.len() - ".lock".len());
        trimmed = trimmed.trim_end_matches(['-', '.']).to_owned();
    }
    if trimmed.is_empty() {
        "thread".to_owned()
    } else {
        trimmed
    }
}

fn truncate_utf8(value: &str, max_bytes: usize) -> String {
    if value.len() <= max_bytes {
        return value.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !value.is_char_boundary(end) {
        end -= 1;
    }
    value[..end].to_owned()
}

fn truncate_edge(value: &str) -> String {
    let trimmed = value.trim_end_matches(['-', '.']);
    if trimmed.is_empty() {
        "thread".to_owned()
    } else {
        trimmed.to_owned()
    }
}
