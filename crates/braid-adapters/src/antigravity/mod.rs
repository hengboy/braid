//! Native adapter for the Antigravity CLI (`agy`) backed by the shared ACP v1 engine.

mod adapter;
mod protocol;

pub use adapter::{AntigravityAdapter, PROVIDER_ID};
