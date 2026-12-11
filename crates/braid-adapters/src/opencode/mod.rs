//! Native adapter for the OpenCode v2 HTTP and server-sent-event protocol.
//!
//! The adapter reaches OpenCode either as an attached server the operator already runs or as a
//! managed child it starts itself, normalises the server's event stream into host events and
//! answers its permission and form replies.

mod adapter;
mod invocation;
mod protocol;

pub use adapter::OpenCodeAdapter;
