//! Native adapter for the Antigravity CLI (`agy`) backed by the shared ACP v1 engine.

mod adapter;
pub(crate) mod protocol;

pub use adapter::{AntigravityAdapter, PROVIDER_ID};
pub(crate) use protocol::mentions_antigravity_auth_failure;
