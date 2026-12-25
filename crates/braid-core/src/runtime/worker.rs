//! Lease-based execution of short, idempotent side effects.
//!
//! Long-lived agent turns never enter this table: they live in the supervisor and are never
//! retried after a crash. What runs here is bounded work such as checkpoints, pull-request sync or
//! session hooks. A worker claims one effect by taking a lease, keeps that lease alive while the
//! handler runs and either marks the effect done or returns it to the queue with a bounded retry
//! budget. A handler that blocks cannot stall the async runtime because it always runs on a
//! blocking thread.

use crate::sync::RwLockRecovery;
use std::collections::HashMap;
use std::sync::{Arc, RwLock, RwLockReadGuard};
use std::time::Duration;

use sqlx::{AssertSqlSafe, Row};
use tokio::sync::{Notify, mpsc};

use crate::error::CoreError;
use crate::storage::Storage;

/// One registered effect body.
///
/// The handler is synchronous by design: it runs on a blocking thread, so lease renewal and other
/// runtime work keep progressing even while it sleeps or shells out. [`Heartbeat`] lets a handler
/// ask for an out-of-band lease extension if a single step takes longer than the lease.
pub trait EffectHandler: Send + Sync {
    /// Execute the effect with its stored JSON payload.
    fn handle(&self, payload: &serde_json::Value, heartbeat: &Heartbeat) -> Result<(), String>;
}

/// Lease handle handed to a running effect handler.
pub struct Heartbeat {
    renewals: mpsc::UnboundedSender<()>,
}

impl Heartbeat {
    /// Request an immediate lease extension.
    ///
    /// The request is queued to the worker's renewal loop, so an error only means the worker no
    /// longer owns the lease and the handler should stop promptly.
    pub fn renew(&self) -> Result<(), String> {
        self.renewals
            .send(())
            .map_err(|_| "outbox worker released the lease".to_owned())
    }
}

/// An effect claimed from the table, already marked as processing.
pub(crate) struct ClaimedEffect {
    pub(crate) effect_id: String,
    effect_type: String,
    pub(crate) payload_json: String,
}

/// Worker that owns the lease protocol for `outbox_effects`.
#[derive(Clone)]
pub struct OutboxWorker {
    storage: Storage,
    lease: Duration,
    handlers: Arc<RwLock<HashMap<String, Arc<dyn EffectHandler>>>>,
    wake: Arc<Notify>,
}

impl OutboxWorker {
    /// Create a worker that leases an effect for `lease` while handling it.
    pub fn new(storage: Storage, lease: Duration) -> Self {
        Self {
            storage,
            lease,
            handlers: Arc::new(RwLock::new(HashMap::new())),
            wake: Arc::new(Notify::new()),
        }
    }

    /// Signal a waiting background loop that new work may be claimable.
    ///
    /// Only producers that know their work must be picked up without waiting for the next poll
    /// interval call this; an ordinary enqueue keeps the polling semantics of its worker.
    pub fn wake(&self) {
        self.wake.notify_one();
    }

    /// Shared wake signal a background loop selects on beside its poll timer.
    pub fn wake_signal(&self) -> Arc<Notify> {
        self.wake.clone()
    }

    /// Register the handler for one effect type.
    pub fn register(&self, effect_type: &str, handler: Arc<dyn EffectHandler>) {
        self.handlers
            .write_or_recover()
            .insert(effect_type.to_owned(), handler);
    }

    /// Persist a new effect and return its id.
    ///
    /// An existing pending or processing effect with the same type and dedupe key is reused, so a
    /// retried command cannot double-schedule the same work.
    pub async fn enqueue(
        &self,
        effect_type: &str,
        dedupe_key: Option<&str>,
        payload: serde_json::Value,
        max_retries: u32,
    ) -> Result<String, CoreError> {
        let mut transaction = self.storage.begin_write().await?;
        let effect_id = self
            .enqueue_in_tx(
                &mut transaction,
                effect_type,
                dedupe_key,
                payload,
                max_retries,
            )
            .await?;
        transaction.commit().await?;
        Ok(effect_id)
    }

    /// Persist a new effect inside a caller-owned transaction.
    ///
    /// The dedupe rule is the same as [`Self::enqueue`], but the check and the insert share the
    /// caller's transaction. A command that commits a state change together with its follow-up
    /// work therefore leaves both or neither, so a crash can never keep a turn without its effect
    /// or schedule an effect for a turn that rolled back.
    pub async fn enqueue_in_tx(
        &self,
        transaction: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        effect_type: &str,
        dedupe_key: Option<&str>,
        payload: serde_json::Value,
        max_retries: u32,
    ) -> Result<String, CoreError> {
        if let Some(key) = dedupe_key {
            // A hook event id identifies one immutable event, so a retried detached delivery that
            // already ran its hook must not run it again after the effect completed. Every other
            // effect keeps the pending/processing window only, so periodic work can be scheduled
            // again once the previous pass is done.
            let statuses = if effect_type == "run_hook" {
                "('pending', 'processing', 'done')"
            } else {
                "('pending', 'processing')"
            };
            let sql = format!(
                "SELECT effect_id FROM outbox_effects \
                 WHERE effect_type = ? AND dedupe_key = ? AND status IN {statuses} \
                 ORDER BY created_at, effect_id LIMIT 1"
            );
            let existing = sqlx::query(AssertSqlSafe(sql))
                .bind(effect_type)
                .bind(key)
                .fetch_optional(&mut **transaction)
                .await?;
            if let Some(row) = existing {
                return Ok(row.try_get("effect_id")?);
            }
        }

        let effect_id = uuid::Uuid::now_v7().to_string();
        let now = crate::now_ms();
        let payload_json = serde_json::to_string(&payload)?;
        sqlx::query(
            "INSERT INTO outbox_effects \
             (effect_id, effect_type, dedupe_key, payload_json, status, locked_until, \
              retry_count, max_retries, created_at, updated_at) \
             VALUES (?, ?, ?, ?, 'pending', NULL, 0, ?, ?, ?)",
        )
        .bind(&effect_id)
        .bind(effect_type)
        .bind(dedupe_key)
        .bind(payload_json)
        .bind(i64::from(max_retries))
        .bind(now)
        .bind(now)
        .execute(&mut **transaction)
        .await?;
        Ok(effect_id)
    }

    /// Claim and run at most one effect, returning the id that was processed.
    ///
    /// Pending effects and processing effects whose lease has expired are both claimable; the
    /// guarded update is what makes the takeover exclusive, so a second worker holding a live lease
    /// never runs the same effect concurrently.
    pub async fn run_once(&self, now_ms: i64) -> Result<Option<String>, CoreError> {
        let Some(claimed) = self.claim_excluding(now_ms, &[]).await? else {
            return Ok(None);
        };
        let effect_id = claimed.effect_id.clone();
        self.execute_claimed(claimed).await?;
        Ok(Some(effect_id))
    }

    /// Claim the oldest claimable effect whose dedupe key starts with no excluded prefix.
    ///
    /// The dedicated hook outbox runs several effects concurrently while keeping one hook id at a
    /// time: its dedupe keys start with `<hook_id>:`, so excluding the busy hook ids leaves the
    /// next effect of every idle hook claimable in outbox order.
    pub(crate) async fn claim_excluding(
        &self,
        now_ms: i64,
        excluded_dedupe_prefixes: &[String],
    ) -> Result<Option<ClaimedEffect>, CoreError> {
        // Only effects this worker can run are claimable. An unregistered type left by another
        // build would otherwise be claimed and released forever, starving the rest of the queue.
        let effect_types: Vec<String> = self.handlers().keys().cloned().collect();
        if effect_types.is_empty() {
            return Ok(None);
        }
        let placeholders = vec!["?"; effect_types.len()].join(", ");
        // Only `?` placeholders are interpolated; every effect type and prefix is bound below.
        let mut sql = format!(
            "SELECT effect_id, effect_type, payload_json FROM outbox_effects \
             WHERE effect_type IN ({placeholders}) \
               AND ((status = 'pending' AND (locked_until IS NULL OR locked_until < ?)) \
                 OR (status = 'processing' AND locked_until IS NOT NULL AND locked_until < ?))"
        );
        if !excluded_dedupe_prefixes.is_empty() {
            sql.push_str(" AND (dedupe_key IS NULL OR (");
            for index in 0..excluded_dedupe_prefixes.len() {
                if index > 0 {
                    sql.push_str(" AND ");
                }
                sql.push_str("substr(dedupe_key, 1, ?) != ?");
            }
            sql.push_str("))");
        }
        sql.push_str(" ORDER BY created_at, effect_id LIMIT 1");

        let mut transaction = self.storage.begin_write().await?;
        let mut candidate = sqlx::query(AssertSqlSafe(sql));
        for effect_type in &effect_types {
            candidate = candidate.bind(effect_type);
        }
        candidate = candidate.bind(now_ms).bind(now_ms);
        for prefix in excluded_dedupe_prefixes {
            candidate = candidate.bind(prefix.chars().count() as i64).bind(prefix);
        }
        let candidate = candidate.fetch_optional(&mut *transaction).await?;
        let Some(row) = candidate else {
            transaction.commit().await?;
            return Ok(None);
        };
        let effect_id: String = row.try_get("effect_id")?;
        let effect_type: String = row.try_get("effect_type")?;
        let payload_json: String = row.try_get("payload_json")?;

        let locked_until = now_ms.saturating_add(self.lease.as_millis() as i64);
        let updated = sqlx::query(
            "UPDATE outbox_effects SET status = 'processing', locked_until = ?, updated_at = ? \
             WHERE effect_id = ? \
               AND ((status = 'pending' AND (locked_until IS NULL OR locked_until < ?)) \
                 OR (status = 'processing' AND locked_until IS NOT NULL AND locked_until < ?))",
        )
        .bind(locked_until)
        .bind(now_ms)
        .bind(&effect_id)
        .bind(now_ms)
        .bind(now_ms)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        if updated.rows_affected() != 1 {
            return Ok(None);
        }
        Ok(Some(ClaimedEffect {
            effect_id,
            effect_type,
            payload_json,
        }))
    }

    /// Run one effect already claimed through [`Self::claim_excluding`].
    ///
    /// Lease renewal and the terminal status write match [`Self::run_once`], so a concurrent hook
    /// runner keeps the same crash and retry contract as the serial worker.
    pub(crate) async fn execute_claimed(&self, claimed: ClaimedEffect) -> Result<(), CoreError> {
        let Some(handler) = self.handler(&claimed.effect_type) else {
            self.release(&claimed.effect_id).await?;
            return Ok(());
        };

        let effect_id = claimed.effect_id;
        let payload: serde_json::Value = serde_json::from_str(&claimed.payload_json)?;
        let lease_ms = self.lease.as_millis().max(1) as i64;

        let (renewals, mut renewal_requests) = mpsc::unbounded_channel::<()>();
        let heartbeat = Heartbeat {
            renewals: renewals.clone(),
        };
        let stop = Arc::new(Notify::new());
        let stop_signal = stop.clone();
        let storage = self.storage.clone();
        let renewal_id = effect_id.clone();
        let renewal_period = Duration::from_millis((lease_ms / 3).max(1) as u64);
        let renewal = tokio::spawn(async move {
            let mut ticker = tokio::time::interval(renewal_period);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    _ = ticker.tick() => {}
                    _ = renewal_requests.recv() => {}
                    _ = stop_signal.notified() => break,
                }
                let until = crate::now_ms().saturating_add(lease_ms);
                let _ = sqlx::query(
                    "UPDATE outbox_effects SET locked_until = ?, updated_at = ? \
                     WHERE effect_id = ? AND status = 'processing'",
                )
                .bind(until)
                .bind(crate::now_ms())
                .bind(&renewal_id)
                .execute(storage.write_pool())
                .await;
            }
        });

        let outcome =
            tokio::task::spawn_blocking(move || handler.handle(&payload, &heartbeat)).await;

        // Stop renewal before writing the terminal status so no late tick can resurrect the lease.
        stop.notify_one();
        let _ = renewal.await;
        drop(renewals);

        let failure = match outcome {
            Ok(Ok(())) => None,
            Ok(Err(message)) => Some(message),
            Err(error) => Some(format!("effect handler panicked: {error}")),
        };
        match failure {
            None => {
                sqlx::query(
                    "UPDATE outbox_effects SET status = 'done', locked_until = NULL, updated_at = ? \
                     WHERE effect_id = ?",
                )
                .bind(crate::now_ms())
                .bind(&effect_id)
                .execute(self.storage.write_pool())
                .await?;
            }
            Some(_) => {
                sqlx::query(
                    "UPDATE outbox_effects SET retry_count = retry_count + 1, \
                     status = CASE WHEN retry_count + 1 > max_retries THEN 'dead_letter' \
                                   ELSE 'pending' END, \
                     locked_until = NULL, updated_at = ? \
                     WHERE effect_id = ?",
                )
                .bind(crate::now_ms())
                .bind(&effect_id)
                .execute(self.storage.write_pool())
                .await?;
            }
        }
        Ok(())
    }

    async fn release(&self, effect_id: &str) -> Result<(), CoreError> {
        sqlx::query(
            "UPDATE outbox_effects SET status = 'pending', locked_until = NULL, updated_at = ? \
             WHERE effect_id = ?",
        )
        .bind(crate::now_ms())
        .bind(effect_id)
        .execute(self.storage.write_pool())
        .await?;
        Ok(())
    }

    fn handler(&self, effect_type: &str) -> Option<Arc<dyn EffectHandler>> {
        self.handlers().get(effect_type).cloned()
    }

    fn handlers(&self) -> RwLockReadGuard<'_, HashMap<String, Arc<dyn EffectHandler>>> {
        self.handlers.read_or_recover()
    }
}
