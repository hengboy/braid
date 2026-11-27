//! In-process serialization for repository-mutating Git work.
//!
//! Git object and reference updates are safe across processes, but Braid still serializes its own
//! writes per project so a checkpoint and a merge cannot contend for the same administrative files.
//! A bounded retry absorbs a lock left by an unrelated Git process.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

use crate::error::GitError;
use crate::is_lock_conflict;

/// Maximum attempts for a Git operation that may collide with an `index.lock` file.
const LOCK_RETRY_ATTEMPTS: usize = 8;

/// A registry of per-project mutexes shared by every Git operation on this adapter instance.
#[derive(Default)]
pub(crate) struct RepoLock {
    entries: Mutex<HashMap<String, Arc<AsyncMutex<()>>>>,
}

impl RepoLock {
    /// Acquire the project's exclusive slot, creating it on first use.
    pub(crate) async fn acquire(&self, project_id: &str) -> OwnedMutexGuard<()> {
        let mutex = {
            let mut entries = self
                .entries
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            entries
                .entry(project_id.to_owned())
                .or_insert_with(|| Arc::new(AsyncMutex::new(())))
                .clone()
        };
        mutex.lock_owned().await
    }
}

/// Run a synchronous Git operation, retrying while another process holds a `*.lock` file.
pub(crate) async fn with_lock_retry<T>(
    mut operation: impl FnMut() -> Result<T, GitError>,
) -> Result<T, GitError> {
    let mut delay = Duration::from_millis(25);
    for attempt in 1..=LOCK_RETRY_ATTEMPTS {
        match operation() {
            Ok(value) => return Ok(value),
            Err(error) if is_lock_conflict(&error) && attempt < LOCK_RETRY_ATTEMPTS => {
                tokio::time::sleep(delay).await;
                delay = delay.saturating_mul(2);
            }
            Err(error) => return Err(error),
        }
    }
    unreachable!("bounded retry loop always returns on its final attempt")
}
