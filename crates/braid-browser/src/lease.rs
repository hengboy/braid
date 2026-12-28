//! Fencing-token control lease coordination between humans and agents.

use braid_core::sync::MutexRecovery;
use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

use braid_core::storage::Storage;
use braid_core::storage::browser::BrowserHandoffCompletion;
use braid_protocol::browser::{ControlLease, LeaseOwnerKind, LeaseStatus};
use tokio::sync::broadcast;
use uuid::Uuid;

use crate::error::{BrowserError, BrowserResult};

/// Lease TTL defaults and bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LeaseConfig {
    pub default_ttl_ms: u64,
    pub max_ttl_ms: u64,
    pub heartbeat_grace_ms: u64,
}

impl Default for LeaseConfig {
    fn default() -> Self {
        Self {
            default_ttl_ms: 60_000,
            max_ttl_ms: 300_000,
            heartbeat_grace_ms: 5_000,
        }
    }
}

/// Result of acquiring a control lease.
#[derive(Debug, Clone, PartialEq)]
pub struct LeaseAcquireResult {
    pub lease: ControlLease,
    pub queued: bool,
    pub queue_position: Option<u32>,
}

/// Broadcast notification emitted whenever the persisted lease of a session changes.
#[derive(Debug, Clone, PartialEq)]
pub struct LeaseChange {
    pub session_id: String,
    pub lease: Option<ControlLease>,
}

#[derive(Debug, Clone)]
struct QueueEntry {
    owner_id: String,
    ttl_ms: Option<u64>,
}

/// Atomic lease acquisition, takeover, validation and release.
pub struct BrowserLeaseManager {
    storage: Storage,
    config: LeaseConfig,
    changes: broadcast::Sender<LeaseChange>,
    queues: Mutex<HashMap<String, VecDeque<QueueEntry>>>,
    operation_lock: tokio::sync::Mutex<()>,
}

impl BrowserLeaseManager {
    /// Create a lease manager.
    pub fn new(storage: Storage, config: LeaseConfig) -> Self {
        let (changes, _) = broadcast::channel(256);
        Self {
            storage,
            config,
            changes,
            queues: Mutex::new(HashMap::new()),
            operation_lock: tokio::sync::Mutex::new(()),
        }
    }

    /// Current lease configuration.
    pub fn config(&self) -> &LeaseConfig {
        &self.config
    }

    /// Subscribe to persisted lease change broadcasts.
    pub fn subscribe(&self) -> broadcast::Receiver<LeaseChange> {
        self.changes.subscribe()
    }

    /// Current persisted lease of a session, if any.
    pub async fn get_lease(&self, session_id: &str) -> BrowserResult<Option<ControlLease>> {
        Ok(self.storage.get_browser_lease(session_id).await?)
    }

    /// Position of an owner already waiting in the session queue, 1-based.
    pub fn queue_position(&self, session_id: &str, owner_id: &str) -> Option<u32> {
        let queues = self.queues.lock_or_recover();
        queues.get(session_id).and_then(|entries| {
            entries
                .iter()
                .position(|entry| entry.owner_id == owner_id)
                .and_then(|index| u32::try_from(index + 1).ok())
        })
    }

    /// Atomically complete one active handoff: restore the session, release human control and
    /// issue a fresh agent lease with an advanced fencing token for the stored agent owner.
    pub async fn complete_handoff(
        &self,
        session_id: &str,
        handoff_id: &str,
        completed_by: Option<&str>,
        ttl_ms: Option<u64>,
    ) -> BrowserResult<BrowserHandoffCompletion> {
        let _guard = self.operation_lock.lock().await;
        let now = braid_core::now_ms();
        let ttl = self.effective_ttl_ms(ttl_ms);
        let lease_id = Uuid::now_v7().to_string();
        let completion = self
            .storage
            .complete_browser_handoff_atomic(handoff_id, &lease_id, ttl, completed_by, now)
            .await?;
        self.remove_queued(session_id, &completion.lease.owner_id);
        self.broadcast(completion.lease.clone());
        Ok(completion)
    }

    /// Add an owner to the session queue without claiming a lease, returning its 1-based position.
    pub async fn queue_only(&self, session_id: &str, owner_id: &str, ttl_ms: Option<u64>) -> u32 {
        let _guard = self.operation_lock.lock().await;
        self.enqueue(session_id, owner_id, ttl_ms)
    }

    /// Release the active lease without promoting a queued owner, used when a handoff ends
    /// without returning control to an agent.
    pub async fn release_without_promote(
        &self,
        session_id: &str,
        owner_id: Option<&str>,
        fencing_token: Option<u64>,
    ) -> BrowserResult<Option<ControlLease>> {
        let _guard = self.operation_lock.lock().await;
        let now = braid_core::now_ms();
        if let Some(token) = fencing_token {
            self.verify_fencing(session_id, token, now).await?;
        }
        if let Some(owner_id) = owner_id
            && let Some(current) = self.storage.get_browser_lease(session_id).await?
            && current.status == LeaseStatus::Active
            && current.owner_id != owner_id
        {
            return Err(BrowserError::ControlRevoked);
        }
        let released = self.storage.release_browser_lease(session_id, now).await?;
        if let Some(lease) = released.clone() {
            self.broadcast(lease);
        }
        Ok(released)
    }

    /// Release any active lease without promoting a queued owner, used when a handoff is
    /// cancelled, expires or its session closes without returning control to an agent.
    ///
    /// The release advances the fencing token so a pre-existing agent lease cannot act after the
    /// handoff reached a terminal state.
    pub async fn release_active_without_promote(
        &self,
        session_id: &str,
    ) -> BrowserResult<Option<ControlLease>> {
        let _guard = self.operation_lock.lock().await;
        let Some(current) = self.storage.get_browser_lease(session_id).await? else {
            return Ok(None);
        };
        if current.status != LeaseStatus::Active {
            return Ok(None);
        }
        let now = braid_core::now_ms();
        let released = self.storage.release_browser_lease(session_id, now).await?;
        if let Some(lease) = released.clone() {
            self.broadcast(lease);
        }
        Ok(released)
    }

    /// Atomically acquire control as an agent, queueing when another owner is active.
    pub async fn acquire(
        &self,
        session_id: &str,
        owner_id: &str,
        read_only: bool,
        ttl_ms: Option<u64>,
    ) -> BrowserResult<LeaseAcquireResult> {
        let _guard = self.operation_lock.lock().await;
        let now = braid_core::now_ms();
        let ttl = self.effective_ttl_ms(ttl_ms);
        let _ = read_only;
        let mut current = self.storage.get_browser_lease(session_id).await?;
        if let Some(lease) = &current
            && lease.status == LeaseStatus::Active
            && lease.expires_at <= now
        {
            if let Some(expired) = self
                .storage
                .expire_browser_lease_if_due(session_id, now)
                .await?
            {
                self.broadcast(expired);
            }
            current = self.storage.get_browser_lease(session_id).await?;
        }
        let has_active = current
            .as_ref()
            .is_some_and(|lease| lease.status == LeaseStatus::Active && lease.expires_at > now);
        if !has_active
            && !self.queue_is_empty(session_id)
            && let Some(promoted) = self.promote_head(session_id, now).await?
        {
            current = Some(promoted);
        }
        if let Some(lease) = current
            && lease.status == LeaseStatus::Active
            && lease.expires_at > now
        {
            if lease.owner_kind == LeaseOwnerKind::Agent && lease.owner_id == owner_id {
                self.remove_queued(session_id, owner_id);
                return Ok(LeaseAcquireResult {
                    lease,
                    queued: false,
                    queue_position: None,
                });
            }
            let position = self.enqueue(session_id, owner_id, ttl_ms);
            return Ok(LeaseAcquireResult {
                lease: queued_placeholder(session_id, owner_id, now),
                queued: true,
                queue_position: Some(position),
            });
        }
        let lease = self
            .claim(session_id, LeaseOwnerKind::Agent, owner_id, ttl, now)
            .await?;
        Ok(LeaseAcquireResult {
            lease,
            queued: false,
            queue_position: None,
        })
    }

    /// Atomically take control as a human operator, preempting any active agent immediately.
    pub async fn take_over_human(
        &self,
        session_id: &str,
        owner_id: &str,
        ttl_ms: Option<u64>,
    ) -> BrowserResult<ControlLease> {
        let _guard = self.operation_lock.lock().await;
        let now = braid_core::now_ms();
        let ttl = self.effective_ttl_ms(ttl_ms);
        let lease = self
            .claim(session_id, LeaseOwnerKind::Human, owner_id, ttl, now)
            .await?;
        Ok(lease)
    }

    /// Release the active lease, advancing the fencing token so inflight callers fail closed.
    pub async fn release(
        &self,
        session_id: &str,
        owner_id: Option<&str>,
        fencing_token: Option<u64>,
    ) -> BrowserResult<Option<ControlLease>> {
        let _guard = self.operation_lock.lock().await;
        let now = braid_core::now_ms();
        if let Some(token) = fencing_token {
            self.verify_fencing(session_id, token, now).await?;
        }
        if let Some(owner_id) = owner_id
            && let Some(current) = self.storage.get_browser_lease(session_id).await?
            && current.status == LeaseStatus::Active
            && current.owner_id != owner_id
        {
            return Err(BrowserError::ControlRevoked);
        }
        let released = self.storage.release_browser_lease(session_id, now).await?;
        if let Some(lease) = released.clone() {
            self.broadcast(lease);
            let _ = self.promote_head(session_id, now).await?;
        }
        Ok(released)
    }

    /// Validate a fencing token and active lease status.
    pub async fn verify_fencing(
        &self,
        session_id: &str,
        fencing_token: u64,
        now: i64,
    ) -> BrowserResult<ControlLease> {
        self.storage
            .validate_browser_lease(session_id, fencing_token, now)
            .await
            .map_err(|_| BrowserError::ControlRevoked)
    }

    /// Revoke the active lease when a session closes or crashes.
    pub async fn revoke_for_session_close(
        &self,
        session_id: &str,
    ) -> BrowserResult<Option<ControlLease>> {
        let _guard = self.operation_lock.lock().await;
        let now = braid_core::now_ms();
        let revoked = self.storage.revoke_browser_lease(session_id, now).await?;
        {
            let mut queues = self.queues.lock_or_recover();
            queues.remove(session_id);
        }
        let _ = self.changes.send(LeaseChange {
            session_id: session_id.to_owned(),
            lease: revoked.clone(),
        });
        Ok(revoked)
    }

    /// Renew the current lease for a longer TTL, advancing the fencing token and keeping queue
    /// state intact.
    pub async fn renew(
        &self,
        session_id: &str,
        fencing_token: u64,
        ttl_ms: Option<u64>,
    ) -> BrowserResult<ControlLease> {
        let _guard = self.operation_lock.lock().await;
        let now = braid_core::now_ms();
        let existing = self.verify_fencing(session_id, fencing_token, now).await?;
        let ttl = self.effective_ttl_ms(ttl_ms);
        let lease = self
            .storage
            .claim_browser_lease(
                session_id,
                existing.owner_kind,
                &existing.owner_id,
                &existing.lease_id,
                ttl,
                now,
            )
            .await?;
        self.broadcast(lease.clone());
        Ok(lease)
    }

    /// Extend the active lease deadline without rotating the fencing token, so a busy agent
    /// keeps its lease across long interaction sequences.
    pub async fn extend(
        &self,
        session_id: &str,
        fencing_token: u64,
    ) -> BrowserResult<ControlLease> {
        let _guard = self.operation_lock.lock().await;
        let now = braid_core::now_ms();
        self.verify_fencing(session_id, fencing_token, now).await?;
        let ttl = self.effective_ttl_ms(None);
        let lease = self
            .storage
            .extend_browser_lease(session_id, fencing_token, now.saturating_add(ttl), now)
            .await?;
        self.broadcast(lease.clone());
        Ok(lease)
    }

    /// Persistently expire the active lease when its deadline has passed and promote the next
    /// queued agent, if any.
    pub async fn expire_if_due(&self, session_id: &str) -> BrowserResult<Option<ControlLease>> {
        let _guard = self.operation_lock.lock().await;
        let now = braid_core::now_ms();
        let expired = self
            .storage
            .expire_browser_lease_if_due(session_id, now)
            .await?;
        if let Some(lease) = expired.clone() {
            self.broadcast(lease);
            let _ = self.promote_head(session_id, now).await?;
        }
        Ok(expired)
    }

    async fn claim(
        &self,
        session_id: &str,
        owner_kind: LeaseOwnerKind,
        owner_id: &str,
        ttl_ms: i64,
        now: i64,
    ) -> BrowserResult<ControlLease> {
        let lease = self
            .storage
            .claim_browser_lease(
                session_id,
                owner_kind,
                owner_id,
                &Uuid::now_v7().to_string(),
                ttl_ms,
                now,
            )
            .await?;
        self.broadcast(lease.clone());
        Ok(lease)
    }

    async fn promote_head(
        &self,
        session_id: &str,
        now: i64,
    ) -> BrowserResult<Option<ControlLease>> {
        let Some(next) = self.pop_queue_head(session_id) else {
            return Ok(None);
        };
        let ttl = self.effective_ttl_ms(next.ttl_ms);
        let lease = self
            .claim(session_id, LeaseOwnerKind::Agent, &next.owner_id, ttl, now)
            .await?;
        Ok(Some(lease))
    }

    fn enqueue(&self, session_id: &str, owner_id: &str, ttl_ms: Option<u64>) -> u32 {
        let mut queues = self.queues.lock_or_recover();
        let entries = queues.entry(session_id.to_owned()).or_default();
        if let Some(index) = entries.iter().position(|entry| entry.owner_id == owner_id) {
            return u32::try_from(index + 1).unwrap_or(u32::MAX);
        }
        entries.push_back(QueueEntry {
            owner_id: owner_id.to_owned(),
            ttl_ms,
        });
        u32::try_from(entries.len()).unwrap_or(u32::MAX)
    }

    fn remove_queued(&self, session_id: &str, owner_id: &str) {
        let mut queues = self.queues.lock_or_recover();
        if let Some(entries) = queues.get_mut(session_id) {
            entries.retain(|entry| entry.owner_id != owner_id);
            if entries.is_empty() {
                queues.remove(session_id);
            }
        }
    }

    fn queue_is_empty(&self, session_id: &str) -> bool {
        let queues = self.queues.lock_or_recover();
        queues.get(session_id).is_none_or(VecDeque::is_empty)
    }

    fn pop_queue_head(&self, session_id: &str) -> Option<QueueEntry> {
        let mut queues = self.queues.lock_or_recover();
        let entry = queues.get_mut(session_id).and_then(VecDeque::pop_front);
        if queues.get(session_id).is_some_and(VecDeque::is_empty) {
            queues.remove(session_id);
        }
        entry
    }

    fn broadcast(&self, lease: ControlLease) {
        let session_id = lease.session_id.clone();
        let _ = self.changes.send(LeaseChange {
            session_id,
            lease: Some(lease),
        });
    }

    fn effective_ttl_ms(&self, requested: Option<u64>) -> i64 {
        let max = self.config.max_ttl_ms.max(1);
        let requested = requested
            .unwrap_or(self.config.default_ttl_ms)
            .clamp(1, max);
        i64::try_from(requested).unwrap_or(i64::MAX)
    }
}

fn queued_placeholder(session_id: &str, owner_id: &str, now: i64) -> ControlLease {
    ControlLease {
        session_id: session_id.to_owned(),
        lease_id: Uuid::now_v7().to_string(),
        owner_kind: LeaseOwnerKind::Agent,
        owner_id: owner_id.to_owned(),
        fencing_token: 0,
        status: LeaseStatus::Released,
        acquired_at: now,
        expires_at: now,
        updated_at: now,
    }
}
