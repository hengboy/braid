//! Generic adapter and shared stdio engine for agents that speak ACP v1.

mod adapter;
pub(crate) mod client;
pub(crate) mod protocol;

pub use adapter::AcpAdapter;
