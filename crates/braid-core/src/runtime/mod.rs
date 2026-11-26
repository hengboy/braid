//! Turn runtime for one Braid host.
//!
//! The modules below split one responsibility each: [`dispatch_policy`] decides what a submitted
//! message should do, [`supervisor`] owns live provider turns, [`hot_buffer`] bounds their memory
//! footprint, [`event_bus`] fans committed and transient events out to subscribers,
//! [`approval_router`] wakes a turn that waits for a human decision and [`worker`] runs bounded
//! side effects under a lease.

pub mod approval_router;
pub mod dispatch_policy;
pub mod event_bus;
pub mod hot_buffer;
pub mod orchestrator;
pub mod supervisor;
pub mod worker;

pub use approval_router::ApprovalRouter;
pub use dispatch_policy::{ActiveTurn, DispatchDecision, DispatchRequest, decide};
pub use event_bus::EventBus;
pub use hot_buffer::{ActiveTurnBuffer, HotBufferLimits};
pub use orchestrator::{Runtime, RuntimeHandle};
pub use supervisor::{ActiveRunSupervisor, ReconcileReport};
pub use worker::{EffectHandler, Heartbeat, OutboxWorker};

use std::time::Duration;

use async_trait::async_trait;

use crate::ports::NormalizedAgentEvent;

/// Receives normalised agent events for persistence and fan-out.
///
/// The runtime never decides what an event means for persisted state; it hands the event to this
/// sink, which is owned by the serial command path.
#[async_trait]
pub trait RuntimeSink: Send + Sync {
    /// Consume one event of the named turn.
    async fn agent_event(&self, turn_id: String, event: NormalizedAgentEvent);
}

/// Tunables shared by every runtime component.
#[derive(Clone, Debug)]
pub struct RuntimeConfig {
    /// Broadcast capacity for committed events.
    pub event_bus_capacity: usize,
    /// Memory and checkpoint budgets of a turn's hot buffer.
    pub hot_buffer_limits: HotBufferLimits,
    /// Depth of the inbound command channel.
    pub command_capacity: usize,
    /// Spacing of the background outbox poll.
    pub outbox_poll_interval: Duration,
    /// Spacing of the background storage maintenance pass.
    pub maintenance_interval: Duration,
}

impl Default for RuntimeConfig {
    fn default() -> Self {
        Self {
            event_bus_capacity: 4096,
            hot_buffer_limits: HotBufferLimits::default(),
            command_capacity: 256,
            outbox_poll_interval: Duration::from_secs(1),
            maintenance_interval: Duration::from_secs(300),
        }
    }
}
