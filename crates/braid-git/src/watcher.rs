//! Debounced file watching for active Git workspaces.
//!
//! At most `max_watchers` workspaces stay attached; the least recently used one is evicted when a
//! new workspace arrives, and selecting an evicted workspace attaches it again.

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
use crate::{args, git_succeeds};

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
    _debouncer: Debouncer<RecommendedWatcher>,
    _path: std::path::PathBuf,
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
        &self,
        workspace_id: &str,
        path: &Path,
    ) -> Result<Debouncer<RecommendedWatcher>, GitError> {
        let sender = self.sender.clone();
        let owner = workspace_id.to_owned();
        // Attaching the recursive watch opens every existing directory, and Linux reports those
        // opens as filesystem events. The debouncer keeps only paths and drops the raw event kind,
        // so those opens can be told apart from real changes only by remembering which directories
        // already existed: their metadata-only events are skipped, while a directory created or
        // removed after the attach still notifies.
        let existing = existing_directories(path);
        let mut debouncer = new_debouncer(DEBOUNCE, move |result: DebounceEventResult| {
            let Ok(events) = result else {
                return;
            };
            if events.iter().any(|event| {
                !is_git_internal_path(&event.path) && !is_attached_directory(&existing, &event.path)
            }) {
                let _ = sender.send(WorkspaceFileChange {
                    workspace_id: owner.clone(),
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
        // A non-Git directory is deliberately left unwatched.
        if !git_succeeds(path, &args(&["rev-parse", "--git-dir"])) {
            return Ok(());
        }
        let mut state = self.state.lock().await;
        state.recency.retain(|entry| entry != workspace_id);
        state.watchers.remove(workspace_id);

        while state.watchers.len() >= self.config.max_watchers.max(1) {
            let Some(evicted) = state.recency.pop_back() else {
                break;
            };
            if state.watchers.remove(&evicted).is_some() {
                tracing::warn!(workspace_id = %evicted, "evicted least recently used workspace watcher");
            }
        }

        let debouncer = self.attach(workspace_id, path).map_err(PortError::from)?;
        state.watchers.insert(
            workspace_id.to_owned(),
            WatchEntry {
                _debouncer: debouncer,
                _path: path.to_path_buf(),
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
