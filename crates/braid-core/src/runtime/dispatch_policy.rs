//! Pure dispatch policy for a message submitted to a thread.
//!
//! The orchestrator resolves every submission through [`decide`] so two clients that act on
//! different views of the same thread converge on one deterministic outcome instead of competing.
//! The decision depends only on the active turn, the provider's capability bits and the request,
//! so it can be unit tested without storage or a provider.

use braid_protocol::domain::{DeliveryIntent, DispatchMode, TurnStatus};
use braid_protocol::host::ProviderCapabilities;

/// The turn a thread is currently running, as far as the orchestrator knows it.
#[derive(Clone, Debug, PartialEq)]
pub struct ActiveTurn {
    /// Identifier of the active turn.
    pub turn_id: String,
    /// Persisted status of the active turn.
    pub status: TurnStatus,
    /// Provider the active turn runs on.
    pub provider: String,
    /// Whether the turn is already being stopped.
    pub stopping: bool,
}

/// A submitted message and the dispatch the client asked for.
#[derive(Clone, Debug, PartialEq)]
pub struct DispatchRequest {
    /// Dispatch mode the client requested.
    pub requested: DispatchMode,
    /// Whether the client insists on its mode or accepts capability-driven convergence.
    pub intent: DeliveryIntent,
    /// Provider the client wants the new message to run on, when it asked for a switch.
    pub provider: Option<String>,
    /// Prompt text, used to detect slash maintenance commands.
    pub text: String,
}

/// What the orchestrator should do with the submitted message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DispatchDecision {
    /// Start a new turn right away.
    StartImmediately,
    /// Inject the message into the named running turn.
    SteerActive { target_turn_id: String },
    /// Persist the message and start it once the active turn ends.
    QueueAfterActive,
    /// Stop the named turn and restart it with the new message.
    RestartActive { target_turn_id: String },
    /// Hold the message until the named turn finishes preparing, then steer it.
    StageForReady { target_turn_id: String },
}

/// Resolve one message submission against the active turn and provider capabilities.
///
/// Free functions keep the policy independent of the runtime that calls it; `decide` has no I/O
/// and no randomness, so repeated submissions of the same request always agree.
pub fn decide(
    active: Option<&ActiveTurn>,
    caps: &ProviderCapabilities,
    req: &DispatchRequest,
    current_provider: &str,
) -> DispatchDecision {
    let Some(active) = active else {
        return DispatchDecision::StartImmediately;
    };
    // A turn whose provider run has not finished is still winding down even when its persisted
    // status is already terminal, so nothing may be merged into it or started beside it.
    if active.stopping {
        return DispatchDecision::QueueAfterActive;
    }
    if is_terminal(active.status) {
        return DispatchDecision::StartImmediately;
    }

    // A slash maintenance command and a provider switch can never be merged into the running turn,
    // so they queue regardless of what the client asked for.
    let provider_switch = matches!(&req.provider, Some(provider) if provider != current_provider);
    if req.text.trim_start().starts_with('/') || provider_switch {
        return DispatchDecision::QueueAfterActive;
    }

    if active.status == TurnStatus::Preparing {
        match req.requested {
            DispatchMode::SteerActive if caps.supports_active_steering => {
                return DispatchDecision::StageForReady {
                    target_turn_id: active.turn_id.clone(),
                };
            }
            // Auto delivery may not be merged into a turn that is still preparing, so it waits for
            // the turn to become ready instead of steering early; an explicit request keeps its
            // queueing behaviour.
            DispatchMode::StartImmediately
                if caps.supports_active_steering
                    && matches!(req.intent, DeliveryIntent::Auto) =>
            {
                return DispatchDecision::StageForReady {
                    target_turn_id: active.turn_id.clone(),
                };
            }
            DispatchMode::RestartActive if caps.supports_interrupt_restart => {
                return DispatchDecision::RestartActive {
                    target_turn_id: active.turn_id.clone(),
                };
            }
            // Any other request against a preparing turn follows the running-turn rules.
            _ => {}
        }
    }

    match req.requested {
        DispatchMode::StartImmediately => match req.intent {
            DeliveryIntent::Explicit | DeliveryIntent::Unknown => {
                DispatchDecision::QueueAfterActive
            }
            DeliveryIntent::Auto => {
                if caps.supports_active_steering {
                    DispatchDecision::SteerActive {
                        target_turn_id: active.turn_id.clone(),
                    }
                } else if caps.supports_queued_messages {
                    DispatchDecision::QueueAfterActive
                } else if caps.supports_interrupt_restart {
                    DispatchDecision::RestartActive {
                        target_turn_id: active.turn_id.clone(),
                    }
                } else {
                    DispatchDecision::QueueAfterActive
                }
            }
        },
        DispatchMode::SteerActive => {
            if caps.supports_active_steering {
                DispatchDecision::SteerActive {
                    target_turn_id: active.turn_id.clone(),
                }
            } else if caps.supports_interrupt_restart {
                DispatchDecision::RestartActive {
                    target_turn_id: active.turn_id.clone(),
                }
            } else {
                DispatchDecision::QueueAfterActive
            }
        }
        DispatchMode::RestartActive => {
            if caps.supports_interrupt_restart {
                DispatchDecision::RestartActive {
                    target_turn_id: active.turn_id.clone(),
                }
            } else {
                DispatchDecision::QueueAfterActive
            }
        }
        // An unknown mode from a newer client can only be honoured safely by queueing it.
        DispatchMode::QueueAfterActive | DispatchMode::Unknown => {
            DispatchDecision::QueueAfterActive
        }
    }
}

fn is_terminal(status: TurnStatus) -> bool {
    matches!(
        status,
        TurnStatus::Completed
            | TurnStatus::Failed
            | TurnStatus::Cancelled
            | TurnStatus::Interrupted
    )
}
