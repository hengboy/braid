//! Debounced file watching for active Git workspaces.
//!
//! At most `max_watchers` workspaces stay attached; the least recently used one is evicted when a
//! new workspace arrives, and selecting an evicted workspace attaches it again. A checkout and,
//! when the checkout is an isolated worktree, its Git directory are watched together, because a
//! commit there rewrites only files outside the checkout.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use async_trait::async_trait;
use braid_core::ports::{PortError, WorkspaceWatcherPort};
use notify::{RecommendedWatcher, RecursiveMode};
use notify_debouncer_mini::{DebounceEventResult, Debouncer, new_debouncer};
use tokio::sync::{Mutex, broadcast};

use crate::error::GitError;
use crate::{args, git_succeeds, git_text};

/// Debounce window applied to raw filesystem events.
const DEBOUNCE: Duration = Duration::from_millis(300);
/// Capacity of the transient change channel.
const CHANNEL_CAPACITY: usize = 256;

/// Watcher configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceWatcherConfig {
    /// Maximum number of workspaces watched at the same time.
    pub max_watchers: usize,
}

/// A transient notification that a watched workspace changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceFileChange {
    /// Workspace that owns the changed files.
    pub workspace_id: String,
    /// Whether any accepted event path lives under a `.git` directory.
    ///
    /// A commit or a push rewrites `HEAD`, the index or a ref under `.git` and nothing in the
    /// checkout, so this flag tells the host that a Git-metadata change is worth inspecting.
    /// Object writes under `.git/objects` stay filtered, so they never set it.
    pub git_metadata: bool,
}

/// Git-backed workspace watcher.
pub struct WorkspaceWatcher {
    config: WorkspaceWatcherConfig,
    state: Mutex<State>,
    sender: broadcast::Sender<WorkspaceFileChange>,
}

struct State {
    /// Most recently used workspace at the front.
    recency: VecDeque<String>,
    watchers: HashMap<String, WatchEntry>,
}

struct WatchEntry {
    /// One debouncer per watched root: the checkout and, when it lies outside
    /// the checkout, the Git directory a commit writes to.
    _debouncers: Vec<Debouncer<RecommendedWatcher>>,
    _paths: Vec<PathBuf>,
}

impl WorkspaceWatcher {
    /// Build a watcher from an explicit configuration.
    pub fn new(config: WorkspaceWatcherConfig) -> Self {
        let (sender, _) = broadcast::channel(CHANNEL_CAPACITY);
        Self {
            config,
            state: Mutex::new(State {
                recency: VecDeque::new(),
                watchers: HashMap::new(),
            }),
            sender,
        }
    }

    /// Subscribe to workspace file changes.
    pub fn subscribe(&self) -> broadcast::Receiver<WorkspaceFileChange> {
        self.sender.subscribe()
    }

    fn attach(
        sender: &broadcast::Sender<WorkspaceFileChange>,
        owner: &str,
        path: &Path,
        existing: HashSet<PathBuf>,
    ) -> Result<Debouncer<RecommendedWatcher>, GitError> {
        let sender = sender.clone();
        let owner = owner.to_owned();
        // Attaching the recursive watch opens every existing directory, and Linux reports those
        // opens as filesystem events. The debouncer keeps only paths and drops the raw event kind,
        // so those opens can be told apart from real changes only by remembering which directories
        // already existed: their metadata-only events are skipped, while a directory created or
        // removed after the attach still notifies.
        let mut debouncer = new_debouncer(DEBOUNCE, move |result: DebounceEventResult| {
            let Ok(events) = result else {
                return;
            };
            let accepted: Vec<_> = events
                .iter()
                .filter(|event| {
                    !is_git_internal_path(&event.path)
                        && !is_attached_directory(&existing, &event.path)
                })
                .collect();
            if !accepted.is_empty() {
                let git_metadata = accepted
                    .iter()
                    .any(|event| is_git_metadata_path(&event.path));
                let _ = sender.send(WorkspaceFileChange {
                    workspace_id: owner.clone(),
                    git_metadata,
                });
            }
        })
        .map_err(|error| {
            GitError::new(
                braid_protocol::error::ErrorCode::Internal,
                format!("file watcher could not start: {error}"),
            )
        })?;
        debouncer
            .watcher()
            .watch(path, RecursiveMode::Recursive)
            .map_err(|error| {
                GitError::new(
                    braid_protocol::error::ErrorCode::Internal,
                    format!("file watcher could not attach: {error}"),
                )
            })?;
        Ok(debouncer)
    }
}

#[async_trait]
impl WorkspaceWatcherPort for WorkspaceWatcher {
    async fn watch(&self, workspace_id: &str, path: &Path) -> Result<(), PortError> {
        {
            let mut state = self.state.lock().await;
            if state.watchers.contains_key(workspace_id) {
                state.recency.retain(|entry| entry != workspace_id);
                state.recency.push_front(workspace_id.to_owned());
                return Ok(());
            }
        }

        // Resolving the Git directory and scanning existing directories run Git and walk the tree,
        // so keep them off the runtime thread and outside the state lock. An isolated worktree keeps
        // `.git` as a pointer file and writes its index, HEAD and reflog under the main repository's
        // `.git/worktrees/<name>`, so that directory has to be resolved and watched too.
        let sender = self.sender.clone();
        let owner = workspace_id.to_owned();
        let path = path.to_path_buf();
        let prepared = tokio::task::spawn_blocking(move || -> Result<_, GitError> {
            // A non-Git directory is deliberately left unwatched.
            if !git_succeeds(&path, &args(&["rev-parse", "--git-dir"])) {
                return Ok(None);
            }
            let git_dir = external_git_dir(&path);
            let existing = existing_directories(&path);
            let mut debouncers = vec![Self::attach(&sender, &owner, &path, existing)?];
            let mut paths = vec![path];
            if let Some(git_dir) = git_dir {
                let existing = existing_directories(&git_dir);
                match Self::attach(&sender, &owner, &git_dir, existing) {
                    Ok(debouncer) => {
                        debouncers.push(debouncer);
                        paths.push(git_dir);
                    }
                    // The checkout watch still reports every content edit, so a Git directory
                    // that cannot be attached degrades commits to the next edit instead of
                    // failing a subscription outright.
                    Err(error) => tracing::warn!(
                        %error,
                        workspace_id = %owner,
                        git_dir = %git_dir.display(),
                        "attaching the workspace Git directory watch failed"
                    ),
                }
            }
            Ok(Some((debouncers, paths)))
        })
        .await
        .map_err(|error| {
            PortError::from(GitError::new(
                braid_protocol::error::ErrorCode::Internal,
                format!("file watcher task failed: {error}"),
            ))
        })?
        .map_err(PortError::from)?;
        let Some((debouncers, paths)) = prepared else {
            return Ok(());
        };

        let mut state = self.state.lock().await;
        if state.watchers.contains_key(workspace_id) {
            state.recency.retain(|entry| entry != workspace_id);
            state.recency.push_front(workspace_id.to_owned());
            return Ok(());
        }
        state.recency.retain(|entry| entry != workspace_id);

        while state.watchers.len() >= self.config.max_watchers.max(1) {
            let Some(evicted) = state.recency.pop_back() else {
                break;
            };
            if state.watchers.remove(&evicted).is_some() {
                tracing::warn!(workspace_id = %evicted, "evicted least recently used workspace watcher");
            }
        }

        state.watchers.insert(
            workspace_id.to_owned(),
            WatchEntry {
                _debouncers: debouncers,
                _paths: paths,
            },
        );
        state.recency.push_front(workspace_id.to_owned());
        Ok(())
    }

    async fn unwatch(&self, workspace_id: &str) -> Result<(), PortError> {
        let mut state = self.state.lock().await;
        state.recency.retain(|entry| entry != workspace_id);
        state.watchers.remove(workspace_id);
        Ok(())
    }

    async fn touch(&self, workspace_id: &str) -> Result<(), PortError> {
        let mut state = self.state.lock().await;
        if !state.watchers.contains_key(workspace_id) {
            return Ok(());
        }
        state.recency.retain(|entry| entry != workspace_id);
        state.recency.push_front(workspace_id.to_owned());
        Ok(())
    }
}

/// The checkout's Git directory when it lives outside the watched tree.
///
/// A shared checkout keeps `.git` inside the watched tree, so its commits already notify and
/// watching the directory twice would only duplicate events. An isolated worktree stores its
/// index, HEAD and reflog in the main repository instead, so that directory has to be watched for
/// a commit, a reset or a stash to register as a change.
fn external_git_dir(root: &Path) -> Option<PathBuf> {
    let root = root.canonicalize().ok()?;
    let resolved = git_text(&root, &args(&["rev-parse", "--absolute-git-dir"]))
        .or_else(|_| git_text(&root, &args(&["rev-parse", "--git-dir"])))
        .ok()?;
    let git_dir = PathBuf::from(resolved);
    let git_dir = if git_dir.is_absolute() {
        git_dir
    } else {
        root.join(git_dir)
    };
    let git_dir = git_dir.canonicalize().ok()?;
    if git_dir.starts_with(&root) {
        return None;
    }
    Some(git_dir)
}

/// Whether an event path is a directory that was already present when the watch attached.
fn is_attached_directory(existing: &HashSet<PathBuf>, path: &Path) -> bool {
    existing.contains(path) && path.is_dir()
}

/// Directories already present under `root`, whose opens only echo the recursive attach.
fn existing_directories(root: &Path) -> HashSet<PathBuf> {
    let mut directories = HashSet::from([root.to_path_buf()]);
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        let Ok(entries) = fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let is_directory = entry.file_type().is_ok_and(|kind| kind.is_dir());
            if !is_directory || is_git_internal_path(&path) || is_bulk_directory(&path) {
                continue;
            }
            pending.push(path.clone());
            directories.insert(path);
        }
    }
    directories
}

/// Whether an event path lives under a `.git` directory.
///
/// A shared checkout writes its `HEAD`, index and refs under `.git/...` inside the watched tree; an
/// isolated worktree writes the same files under the main repository's `.git/worktrees/<name>/...`,
/// which is watched separately. Either way a `.git` path component marks Git metadata rather than
/// a content change.
fn is_git_metadata_path(path: &Path) -> bool {
    path.components()
        .any(|component| component.as_os_str().to_string_lossy() == ".git")
}

/// Whether an event path is Git's internal object store.
///
/// Only object writes are noise; a tracked file that merely lives under a directory named
/// `dist`, `target`, `node_modules` or `.venv` is still a real diff change and must notify.
fn is_git_internal_path(path: &Path) -> bool {
    let components: Vec<String> = path
        .components()
        .map(|component| component.as_os_str().to_string_lossy().into_owned())
        .collect();
    components
        .windows(2)
        .any(|pair| pair[0] == ".git" && pair[1] == "objects")
}

/// Whether a directory only holds bulk output the attach-time walk can skip.
fn is_bulk_directory(path: &Path) -> bool {
    path.components().any(|component| {
        matches!(
            component.as_os_str().to_string_lossy().as_ref(),
            "node_modules" | "target" | "dist" | ".venv"
        )
    })
}
