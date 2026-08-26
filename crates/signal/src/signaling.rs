//! The `Signaling` trait: a generic, opaque-payload delivery channel between
//! peers, identified by `PeerId`. Callers (in `freevoice-net`) layer their own
//! protocol messages on top by serializing into `payload`. Nothing outside
//! this crate is allowed to know which implementation is in use.

use async_trait::async_trait;
use freevoice_core::PeerId;
use thiserror::Error;

/// # A note on size
///
/// `PeerUnreachable` carries a `PeerId`, which wraps an
/// `ed25519_dalek::VerifyingKey`. That key caches its decompressed
/// `EdwardsPoint` alongside the compressed bytes, so this enum lands around
/// 200 bytes and trips `clippy::result_large_err` (default threshold: 128) at
/// every function returning `Result<_, SignalError>`.
///
/// The lint's fix is to box the variant's payload. That is deliberately not
/// done here, because it would change the public shape of `SignalError` for
/// every caller that constructs or matches on it, and every one of those call
/// sites is on a cold path — connection setup, not per-frame — where moving a
/// 200-byte `Err` is not measurable against a network round trip.
///
/// The lint is therefore silenced at the two modules that hit it
/// (`freevoice_signal::local` and `freevoice_net::connection`) rather than
/// worked around at the type level. Revisit if this enum grows further, or the
/// next time the crate's public API is broken for another reason.
#[derive(Debug, Error)]
pub enum SignalError {
    #[error("signaling channel closed")]
    Closed,
    #[error("peer {0} is not reachable over this signaling channel")]
    PeerUnreachable(PeerId),
    #[error("signaling I/O error: {0}")]
    Io(String),
}

#[async_trait]
pub trait Signaling: Send + Sync {
    async fn send(&self, to: PeerId, payload: Vec<u8>) -> Result<(), SignalError>;

    /// Waits for the next inbound message from any peer.
    async fn recv(&self) -> Result<(PeerId, Vec<u8>), SignalError>;
}
