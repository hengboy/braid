//! Native L3 provider adapters.
//!
//! Each adapter drives a locally installed agent CLI over its own stdio protocol, or over the
//! loopback HTTP and server-sent-event surface an agent server exposes, and normalises the wire
//! traffic into [`braid_core::ports::NormalizedAgentEvent`]s. The crate depends only on the wire
//! schema and the host core ports; process discovery, process-tree lifecycle and the streaming
//! watchdog are shared between adapters.

pub mod acp;
pub mod agent_session_cleanup;
pub mod agent_sessions;
pub mod antigravity;
pub mod bridge;
pub mod claude_cli;
pub mod codex;
mod elicitation;
pub mod executable;
pub mod extensions;
pub mod lightweight;
pub mod maintenance;
pub mod opencode;
pub mod process;
mod provider_message;
pub mod quota;
pub mod registry;
pub mod tools;
