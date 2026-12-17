//! Canonical Braid wire schema shared by every backend layer and exported to TypeScript.
//!
//! The types in this crate are the single authority for the `braid.v1` protocol. They are
//! intentionally additive: network structs tolerate missing and unknown fields, and every
//! status/activity/permission enum maps unrecognized wire strings to an `Unknown` variant so a
//! newer peer can never crash an older one.

/// Current wire protocol version advertised by `/ws/rpc` hosts.
pub const PROTOCOL_VERSION: u32 = 2;

/// Oldest wire protocol version this build can still interoperate with.
pub const MIN_COMPATIBLE_PROTOCOL: u32 = 1;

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

pub mod browser;
pub mod domain;
pub mod error;
pub mod host;
pub mod http;
pub mod rpc;

pub use browser::*;
pub use domain::*;
pub use error::*;
pub use host::*;
pub use http::*;
pub use rpc::*;
