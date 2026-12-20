//! Self-contained Chromium DevTools Protocol transport and client.

pub mod client;
pub mod transport;

pub use client::CdpClient;
pub use transport::{
    CdpError, CdpRequest, CdpResponse, CdpTransport, LoopbackWsTransport, PipeTransport,
};
