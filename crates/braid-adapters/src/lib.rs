//! Native Track A provider adapters.
//!
//! Each adapter drives a locally installed agent CLI over its own stdio protocol and normalises
//! the wire traffic into [`braid_core::ports::NormalizedAgentEvent`]s. The crate depends only on
//! the wire schema and the host core ports; process discovery, process-tree lifecycle and the
//! streaming watchdog are shared between adapters.

pub mod claude_cli;
pub mod codex;
pub mod executable;
pub mod process;
pub mod registry;
