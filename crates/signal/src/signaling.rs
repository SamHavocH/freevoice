//! The `Signaling` trait: a generic, opaque-payload delivery channel between
//! peers, identified by `PeerId`. Callers (in `freevoice-net`) layer their own
//! protocol messages on top by serializing into `payload`. Nothing outside
//! this crate is allowed to know which implementation is in use.

use async_trait::async_trait;
use freevoice_core::PeerId;
use thiserror::Error;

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
