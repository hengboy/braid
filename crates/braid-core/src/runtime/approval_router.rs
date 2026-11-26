//! In-memory wake-up routing between a persisted approval decision and the turn that waits on it.
//!
//! The orchestrator commits the resolution first and then hands the decision to this router, so a
//! turn resumes only after the state change is durable. A first decision wins: the pending entry is
//! removed before the value is sent, which makes concurrent responses from several clients
//! idempotent without any locking in the turn itself.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use braid_protocol::domain::ApprovalDecision;
use tokio::sync::oneshot;

/// Registry of approval requests whose turn is waiting for a decision.
#[derive(Default)]
pub struct ApprovalRouter {
    pending: Mutex<HashMap<String, oneshot::Sender<ApprovalDecision>>>,
}

impl ApprovalRouter {
    /// Create an empty router behind a shared pointer.
    ///
    /// The router is shared between the orchestrator that resolves approvals and the turn
    /// supervisor that waits on them, so construction returns the `Arc` callers need.
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Register interest in one approval and return the channel that receives its decision.
    ///
    /// Registering an id that is already pending replaces the earlier waiter; the earlier receiver
    /// then observes the channel closing rather than a stale decision.
    pub fn register(&self, approval_id: &str) -> oneshot::Receiver<ApprovalDecision> {
        let (sender, receiver) = oneshot::channel();
        self.pending().insert(approval_id.to_owned(), sender);
        receiver
    }

    /// Deliver the decision for an approval.
    ///
    /// Returns `true` only for the call that removed the pending entry, so a caller can tell a
    /// first resolution from a duplicate response.
    pub fn resolve(&self, approval_id: &str, decision: ApprovalDecision) -> bool {
        let Some(sender) = self.pending().remove(approval_id) else {
            return false;
        };
        // A closed receiver means the turn already ended; the decision is still consumed exactly
        // once, which is what the idempotency contract requires.
        let _ = sender.send(decision);
        true
    }

    /// Abandon the waiter of an approval that will never receive a decision.
    ///
    /// Dropping the sender closes the receiver, so a turn that is already being torn down wakes
    /// with a closed channel instead of a decision that arrived after cancellation. Returns whether
    /// an entry was removed, which tells a caller whether a waiter still existed.
    pub fn cancel(&self, approval_id: &str) -> bool {
        self.pending().remove(approval_id).is_some()
    }

    /// Whether a decision is still awaited for this approval.
    pub fn is_pending(&self, approval_id: &str) -> bool {
        self.pending().contains_key(approval_id)
    }

    /// Identifiers of every approval still awaiting a decision.
    pub fn pending_ids(&self) -> Vec<String> {
        self.pending().keys().cloned().collect()
    }

    fn pending(&self) -> MutexGuard<'_, HashMap<String, oneshot::Sender<ApprovalDecision>>> {
        self.pending
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }
}
