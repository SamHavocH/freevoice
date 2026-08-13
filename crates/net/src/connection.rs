//! Orchestrates one connection attempt: exchange candidates over signaling,
//! synchronize a hole punch, and report the path used. This is the thin
//! async glue tying together `wire`, `holepunch`, and `transport` — the
//! algorithmic pieces are tested in isolation in their own modules.

use crate::holepunch::dial_delay;
use crate::path::{log_path_used, ConnectionPath};
use crate::transport::{hole_punch, TransportError};
use crate::wire::SignalMessage;
use corrente_core::PeerId;
use corrente_signal::{SignalError, Signaling};
use std::net::SocketAddr;
use std::time::Duration;
use thiserror::Error;
use tokio::net::UdpSocket;

#[derive(Debug, Error)]
pub enum ConnectError {
    #[error("signaling error: {0}")]
    Signaling(#[from] SignalError),
    #[error("failed to decode signaling payload")]
    Decode,
    #[error("direct connection failed and no relay is wired up yet: {0}")]
    NeedsRelay(TransportError),
}

const HOLE_PUNCH_TIMEOUT: Duration = Duration::from_millis(500);

async fn send(
    signaling: &impl Signaling,
    to: PeerId,
    msg: &SignalMessage,
) -> Result<(), ConnectError> {
    let mut buf = Vec::new();
    ciborium::ser::into_writer(msg, &mut buf).map_err(|_| ConnectError::Decode)?;
    signaling.send(to, buf).await?;
    Ok(())
}

async fn recv_offer(
    signaling: &impl Signaling,
) -> Result<(SocketAddr, Duration, u64), ConnectError> {
    loop {
        let (_from, payload) = signaling.recv().await?;
        let msg: SignalMessage =
            ciborium::de::from_reader(&payload[..]).map_err(|_| ConnectError::Decode)?;
        if let SignalMessage::HolePunchOffer {
            candidates,
            measured_rtt,
            nonce,
        } = msg
        {
            let Some(addr) = candidates.into_iter().next() else {
                continue;
            };
            return Ok((addr, measured_rtt, nonce));
        }
    }
}

/// Attempts a direct connection to `peer_id`: both sides exchange their
/// candidate address over `signaling`, then synchronize a hole punch using
/// `assumed_rtt` (a caller-supplied RTT estimate to the signaling peer —
/// production callers measure this; see `holepunch::dial_delay`'s docs for
/// why it drives the dial timing).
///
/// Returns the path used on success. On failure, the connection needs a
/// relay — allocating and using one is not wired into this function yet
/// (see `relay.rs` for the allocation logic, which is tested standalone).
pub async fn establish_direct(
    signaling: &impl Signaling,
    socket: &UdpSocket,
    peer_id: PeerId,
    local_candidate: SocketAddr,
    assumed_rtt: Duration,
    nonce: u64,
) -> Result<ConnectionPath, ConnectError> {
    send(
        signaling,
        peer_id,
        &SignalMessage::HolePunchOffer {
            candidates: vec![local_candidate],
            measured_rtt: assumed_rtt,
            nonce,
        },
    )
    .await?;

    let (peer_addr, _peer_rtt, _peer_nonce) = recv_offer(signaling).await?;

    tokio::time::sleep(dial_delay(assumed_rtt)).await;

    hole_punch(socket, peer_addr, nonce, HOLE_PUNCH_TIMEOUT)
        .await
        .map_err(ConnectError::NeedsRelay)?;

    let path = if peer_addr.is_ipv6() {
        ConnectionPath::DirectIpv6
    } else {
        ConnectionPath::Direct
    };
    log_path_used(peer_id, path);
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use corrente_signal::{LocalSignaling, LocalSignalingServer};
    use ed25519_dalek::SigningKey;
    use rand::rngs::OsRng;

    fn peer() -> PeerId {
        PeerId(SigningKey::generate(&mut OsRng).verifying_key())
    }

    /// End-to-end: two in-process "peers" each bind their own UDP socket,
    /// negotiate over a real `LocalSignaling` WebSocket hub, and hole-punch
    /// each other on loopback — the closest single-machine proxy for M1's
    /// "two processes behind different NATs exchange bytes" criterion.
    /// The NAT-mapping-specific cone/symmetric behavior is exercised
    /// separately in `tests/nat_holepunch.rs`; this test proves the
    /// signaling + timing + transport pieces actually compose.
    #[tokio::test]
    async fn two_peers_connect_directly_via_signaling() {
        let signal_server = LocalSignalingServer::bind("127.0.0.1:0").await.unwrap();
        let alice_id = peer();
        let bob_id = peer();

        let alice_signal = LocalSignaling::connect(signal_server.local_addr, alice_id)
            .await
            .unwrap();
        let bob_signal = LocalSignaling::connect(signal_server.local_addr, bob_id)
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;

        let alice_socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let bob_socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let alice_addr = alice_socket.local_addr().unwrap();
        let bob_addr = bob_socket.local_addr().unwrap();

        let rtt = Duration::from_millis(10);
        let (res_a, res_b) = tokio::join!(
            establish_direct(&alice_signal, &alice_socket, bob_id, alice_addr, rtt, 1),
            establish_direct(&bob_signal, &bob_socket, alice_id, bob_addr, rtt, 1),
        );

        assert_eq!(res_a.unwrap(), ConnectionPath::Direct);
        assert_eq!(res_b.unwrap(), ConnectionPath::Direct);
    }
}
