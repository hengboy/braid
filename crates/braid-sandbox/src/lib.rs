//! Session workspace isolation: the single authority for path decisions and OS sandbox bodies.
//!
//! The crate is a leaf beside `braid-protocol`. It declares no other `braid-*` dependency and uses
//! `std` only, so every host layer may depend on it without creating a cycle. Two responsibilities
//! live here and nowhere else:
//!
//! * [`SessionIsolationPolicy::decide`] answers, deterministically, whether a concrete path is
//!   readable, writable or denied for one session. The host uses it for previews, preflight checks,
//!   approval cards and the sandbox-awareness prompt; it is never a security boundary by itself.
//! * [`SessionIsolationPolicy::sbpl_profile`], [`SessionIsolationPolicy::bwrap_args`] and
//!   [`SessionIsolationPolicy::command_wrapper`] compile the same policy into the body of an OS
//!   sandbox (macOS Seatbelt or Linux Bubblewrap), which *is* the boundary: the provider subprocess
//!   tree cannot widen it.
//!
//! Access priority is fixed and compiled once per policy: hard deny, then explicit grants plus the
//! session workspace and runtime directory, then the read-only toolchain and provider runtime, then
//! default deny.

mod bwrap;
mod git;
mod hard_deny;
mod paths;
mod policy;
mod probe;
mod provider;
mod seatbelt;
mod violation;

pub use policy::{
    AccessMode, DenyReason, IsolationPolicyInput, PathDecision, PathGrantSpec, SandboxCapabilities,
    SandboxCommand, SessionIsolationPolicy,
};
pub use probe::{BackendKind, SandboxCapability, SandboxCapabilityStatus, probe_sandbox};
pub use provider::ProviderRuntimeProfile;
pub use violation::{SandboxViolation, parse_seatbelt_denial};
