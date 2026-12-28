//! Canonical Braid wire schema shared by every backend layer and exported to TypeScript.
//!
//! The types in this crate are the single authority for the `braid.v1` protocol. They are
//! intentionally additive: network structs tolerate missing and unknown fields, and every
//! status/activity/permission enum maps unrecognized wire strings to an `Unknown` variant so a
//! newer peer can never crash an older one.

/// Current wire protocol version advertised by `/ws/rpc` hosts.
pub const PROTOCOL_VERSION: u32 = 5;

/// Oldest wire protocol version this build can still interoperate with.
pub const MIN_COMPATIBLE_PROTOCOL: u32 = 5;

/// WebSocket subprotocol negotiated for JSON-RPC control traffic.
pub const WS_SUBPROTOCOL: &str = "braid.v1";

/// Declares a string-valued wire enum whose unknown inputs degrade to `Unknown`.
///
/// A plain unit-only enum cannot use `#[serde(other)]` (serde only supports it for tagged or
/// untagged representations), so deserialization is implemented explicitly while serialization
/// stays derived with `snake_case` renaming.
macro_rules! wire_enum {
    (
        $(#[$meta:meta])*
        $name:ident {
            $($(#[$variant_meta:meta])* $variant:ident => $text:literal),+ $(,)?
        }
    ) => {
        #[derive(serde::Serialize, Clone, Copy, Debug, PartialEq, Eq, Hash, ts_rs::TS)]
        $(#[$meta])*
        #[serde(rename_all = "snake_case")]
        pub enum $name {
            $($(#[$variant_meta])* $variant,)+
            /// Forward-compatibility fallback for values introduced by a newer peer.
            Unknown,
        }

        impl $name {
            /// Canonical lowercase wire representation of this value.
            pub fn as_str(&self) -> &'static str {
                match self {
                    $(Self::$variant => $text,)+
                    Self::Unknown => "unknown",
                }
            }
        }

        impl ::core::default::Default for $name {
            fn default() -> Self {
                Self::Unknown
            }
        }

        impl<'de> serde::Deserialize<'de> for $name {
            fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
            where
                D: serde::Deserializer<'de>,
            {
                let raw = <::std::string::String as serde::Deserialize>::deserialize(deserializer)?;
                Ok(match raw.as_str() {
                    $($text => Self::$variant,)+
                    _ => Self::Unknown,
                })
            }
        }
    };
}

pub mod agent_team;
pub mod browser;
pub mod domain;
pub mod error;
pub mod host;
pub mod http;
pub mod plugin;
pub mod rpc;

pub use agent_team::*;
pub use browser::*;
pub use domain::*;
pub use error::*;
pub use host::*;
pub use http::*;
pub use plugin::*;
pub use rpc::*;

/// Agent-facing instructions installed by `braid skills install` and the desktop CLI settings.
pub const BRAID_SKILL_MD: &str = r#"---
name: braid
description: Drive the local Braid host from an agent or script with the `braid` CLI.
---

# Braid CLI skill

Use the `braid` command when work should run in a separate Braid thread or isolated worktree, or
when you need to inspect/poll another Braid thread. Inside a Braid-launched agent, `BRAID_HOST_URL`
and `BRAID_TOKEN` (plus `BRAID_THREAD_ID`, `BRAID_WORKSPACE_ID`, `BRAID_PROJECT_ID`) are injected
automatically; never print or persist the token.

## Common commands

- `braid project list --json` — list registered projects and their ids.
- `braid thread create --project <project_id> --title "<title>" --isolate --prompt "<task>" --wait --json`
  — create a new isolated worktree thread, submit the prompt and wait for it to become idle.
- `braid thread list [--project <project_id>] --json` — list threads.
- `braid thread show <thread_id> --json` — read the thread snapshot.
- `braid thread send <thread_id> --text "<message>" --json` — send a follow-up message.
- `braid thread wait <thread_id> --timeout 180 --json` — wait until the thread is idle.
- `braid thread cancel <thread_id> --json` — cancel the active or oldest queued turn.
- `braid worktree list --project <project_id> --json` — list workspaces of a project.
- `braid worktree rm <workspace_id> --force --json` — remove one isolated worktree.
- `braid diff show --thread <thread_id> --json` — read the difference for the thread workspace.
- `braid checkpoint list --thread <thread_id> --json` — list checkpoints.
- `braid skills status --json` — show installed skill paths.

## Rules

- Use `--json` for machine-readable output: success is `{"ok":true,"result":...}` and failure is
  `{"ok":false,"error":{"code","message"}}` with a non-zero exit code.
- Stay within the project/workspace you were given; do not approve tool permissions on behalf of a
  human. Ask the operator when a host approval is required.
- Prefer `thread create --isolate` for independent work so parallel agents never share a checkout.
"#;
