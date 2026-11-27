//! Workspace terminal adapter for Braid.
//!
//! The crate spawns interactive shells and Quick Action commands inside workspace directories,
//! streams their output through bounded 16 ms / 64 KiB frames, and retains a short replay buffer so
//! a late attach still observes a finished command. Sessions are capped per manager, and only a
//! session whose child is still alive occupies the cap.

mod coalescer;
mod error;
mod session;

pub use error::PtyError;
pub use session::{PtyAttachment, PtyManager, PtyManagerConfig};
