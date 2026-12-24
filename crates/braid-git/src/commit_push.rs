//! Explicit workspace commit and push operations.

use std::path::{Path, PathBuf};

use braid_core::ports::{
    WorkspaceCommitOutcome, WorkspaceCommitRequest, WorkspacePushOutcome, WorkspacePushRequest,
};

use crate::error::GitError;
use crate::lock::with_lock_retry;
use crate::worktree::{index_has_changes, merge_in_progress, worktree_is_dirty};
use crate::{
    GitWorkspace, args, current_branch, git_capture, git_capture_env, git_failure_message,
    git_text, identity_overrides,
};

impl GitWorkspace {
    /// Stage every change in the checkout and commit it without merging.
    pub(crate) async fn commit_workspace_inner(
        &self,
        request: WorkspaceCommitRequest,
    ) -> Result<WorkspaceCommitOutcome, GitError> {
        let _guard = self.locks.acquire(&request.project_id).await;
        let message = request.message.trim();
        if message.is_empty() {
            return Err(GitError::validation("commit message must not be empty"));
        }
        let dir = workspace_directory(&request.worktree_path)?;
        if merge_in_progress(&dir)? {
            return Err(GitError::invalid_state(
                "cannot commit while a merge, rebase, cherry-pick or revert is in progress",
            ));
        }
        if !worktree_is_dirty(&dir)? {
            return Err(GitError::invalid_state(
                "working tree has no changes to commit",
            ));
        }
        let add = args(&["add", "-A", "--", "."]);
        with_lock_retry(|| {
            let output = git_capture(&dir, &add)?;
            if output.status.success() {
                Ok(())
            } else {
                Err(GitError::git_unavailable(git_failure_message(
                    &add, &output,
                )))
            }
        })
        .await?;
        if !index_has_changes(&dir)? {
            return Err(GitError::invalid_state(
                "working tree has no changes to commit",
            ));
        }
        let mut commit = identity_overrides(&dir);
        commit.extend(args(&["commit", "-m", message]));
        with_lock_retry(|| {
            let output = git_capture(&dir, &commit)?;
            if output.status.success() {
                Ok(())
            } else {
                Err(GitError::git_unavailable(git_failure_message(
                    &commit, &output,
                )))
            }
        })
        .await?;
        let commit_sha = git_text(&dir, &args(&["rev-parse", "HEAD"]))?;
        Ok(WorkspaceCommitOutcome { commit_sha })
    }

    /// Push the checkout's current branch to its upstream or to `origin`.
    pub(crate) async fn push_workspace_inner(
        &self,
        request: WorkspacePushRequest,
    ) -> Result<WorkspacePushOutcome, GitError> {
        let _guard = self.locks.acquire(&request.project_id).await;
        let dir = workspace_directory(&request.worktree_path)?;
        let branch = current_branch(&dir)
            .map_err(|error| GitError::invalid_state(error.message().to_owned()))?;
        let upstream = git_capture(
            &dir,
            &args(&[
                "rev-parse",
                "--abbrev-ref",
                "--symbolic-full-name",
                "@{upstream}",
            ]),
        )?;
        let environment = vec![("GIT_TERMINAL_PROMPT".to_owned(), "0".to_owned())];
        let push_args = if upstream.status.success() {
            args(&["push"])
        } else {
            let origin = git_capture(&dir, &args(&["remote", "get-url", "origin"]))?;
            if !origin.status.success() {
                return Err(GitError::invalid_state(
                    "workspace has no upstream and no origin remote to push to",
                ));
            }
            args(&["push", "-u", "origin", branch.as_str()])
        };
        with_lock_retry(|| {
            let output = git_capture_env(&dir, &push_args, &environment)?;
            if output.status.success() {
                Ok(())
            } else {
                Err(GitError::git_unavailable(git_failure_message(
                    &push_args, &output,
                )))
            }
        })
        .await?;
        Ok(WorkspacePushOutcome { branch })
    }
}

/// Resolve the checkout directory and verify it exists.
fn workspace_directory(path: &Path) -> Result<PathBuf, GitError> {
    let directory = path.canonicalize().map_err(|error| {
        GitError::not_found(format!(
            "workspace checkout does not exist: {} ({error})",
            path.display()
        ))
    })?;
    if !directory.is_dir() {
        return Err(GitError::not_found(format!(
            "workspace checkout is not a directory: {}",
            path.display()
        )));
    }
    Ok(directory)
}
