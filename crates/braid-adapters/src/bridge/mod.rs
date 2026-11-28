//! Optional Claude Agent SDK bridge adapter.
//!
//! The bridge talks to a long-lived NDJSON sidecar that multiplexes concurrent Claude turns over a
//! single child process. This module owns the shared process lifecycle and routes each sidecar
//! frame back to the turn that started it; the sidecar itself owns the provider conversation.

mod adapter;

pub use adapter::ClaudeSdkBridgeAdapter;
