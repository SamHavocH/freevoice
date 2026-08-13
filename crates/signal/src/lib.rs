//! Signaling trait and implementations. `LocalSignaling` (behind the
//! `dev-signaling` feature) is a WebSocket dev hub only — never production.
//! `FreenetSignaling` arrives in M4.

pub mod signaling;

#[cfg(feature = "dev-signaling")]
pub mod local;

pub use signaling::{SignalError, Signaling};

#[cfg(feature = "dev-signaling")]
pub use local::{LocalSignaling, LocalSignalingServer};
