//! A running relay: peers register their UDP address, then forward payloads
//! to each other through it. Enforces the same `Allocation` invariants from
//! `relay.rs` (no amplification, capped, expiring) per registered peer.
//!
//! Registration itself proves nothing about who's allowed to relay — the
//! decision to grant an allocation at all (`relay::may_act_as_relay`,
//! reachability, link metering) happens over signaling before a peer is
//! ever told this relay's address; this module only enforces the budget
//! once a peer is already relaying.

use crate::relay::Allocation;
use freevoice_core::PeerId;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io;
use std::net::SocketAddr;
use std::time::{Duration, Instant};
use tokio::net::UdpSocket;

#[derive(Serialize, Deserialize)]
pub enum RelayDatagram {
    /// "I am `peer_id`; remember the address this arrived from as mine."
    Register { peer_id: PeerId },
    /// "Forward `payload` to `to` on my behalf."
    Forward { to: PeerId, payload: Vec<u8> },
    /// "Here is a payload `from` someone relaying through you."
    Delivered { from: PeerId, payload: Vec<u8> },
}

const MAX_DATAGRAM: usize = 1200;

/// Runs a relay node forever on `socket`, granting every registrant a
/// default allocation. Returns only on a socket I/O error.
pub async fn run_relay_node(
    socket: &UdpSocket,
    max_bytes: u64,
    max_duration: Duration,
) -> io::Result<()> {
    let mut registrations: HashMap<PeerId, SocketAddr> = HashMap::new();
    let mut by_addr: HashMap<SocketAddr, PeerId> = HashMap::new();
    let mut allocations: HashMap<PeerId, Allocation> = HashMap::new();
    let mut buf = vec![0u8; MAX_DATAGRAM];

    loop {
        let (n, from) = socket.recv_from(&mut buf).await?;
        let Ok(msg) = ciborium::de::from_reader::<RelayDatagram, _>(&buf[..n]) else {
            continue;
        };
        match msg {
            RelayDatagram::Register { peer_id } => {
                registrations.insert(peer_id, from);
                by_addr.insert(from, peer_id);
                allocations
                    .entry(peer_id)
                    .or_insert_with(|| Allocation::new(Instant::now(), max_bytes, max_duration));
            }
            RelayDatagram::Forward { to, payload } => {
                let Some(&sender) = by_addr.get(&from) else {
                    continue; // must register before forwarding
                };
                let now = Instant::now();
                let Some(alloc) = allocations.get_mut(&sender) else {
                    continue;
                };
                alloc.record_received(payload.len());
                if alloc.try_emit(payload.len(), now).is_err() {
                    continue; // over cap, expired, or (structurally impossible
                              // here) would amplify — drop rather than relay
                }
                let Some(&target_addr) = registrations.get(&to) else {
                    continue; // target hasn't registered with this relay
                };
                let mut out = Vec::new();
                if ciborium::ser::into_writer(
                    &RelayDatagram::Delivered {
                        from: sender,
                        payload,
                    },
                    &mut out,
                )
                .is_ok()
                {
                    let _ = socket.send_to(&out, target_addr).await;
                }
            }
            RelayDatagram::Delivered { .. } => {} // relays don't receive this
        }
    }
}

pub async fn register(
    socket: &UdpSocket,
    relay_addr: SocketAddr,
    self_id: PeerId,
) -> io::Result<()> {
    let mut buf = Vec::new();
    let _ = ciborium::ser::into_writer(&RelayDatagram::Register { peer_id: self_id }, &mut buf);
    socket.send_to(&buf, relay_addr).await?;
    Ok(())
}

pub async fn forward(
    socket: &UdpSocket,
    relay_addr: SocketAddr,
    to: PeerId,
    payload: Vec<u8>,
) -> io::Result<()> {
    let mut buf = Vec::new();
    let _ = ciborium::ser::into_writer(&RelayDatagram::Forward { to, payload }, &mut buf);
    socket.send_to(&buf, relay_addr).await?;
    Ok(())
}

/// Waits for one `Delivered` datagram from `relay_addr` and returns its
/// `(from, payload)`. Ignores anything not from the relay itself.
pub async fn recv_delivered(
    socket: &UdpSocket,
    relay_addr: SocketAddr,
) -> io::Result<(PeerId, Vec<u8>)> {
    let mut buf = vec![0u8; MAX_DATAGRAM];
    loop {
        let (n, from) = socket.recv_from(&mut buf).await?;
        if from != relay_addr {
            continue;
        }
        if let Ok(RelayDatagram::Delivered {
            from: sender,
            payload,
        }) = ciborium::de::from_reader(&buf[..n])
        {
            return Ok((sender, payload));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::SigningKey;
    use rand::rngs::OsRng;

    fn peer() -> PeerId {
        PeerId(SigningKey::generate(&mut OsRng).verifying_key())
    }

    #[tokio::test]
    async fn two_peers_exchange_a_message_through_a_relay() {
        let relay_socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let relay_addr = relay_socket.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = run_relay_node(&relay_socket, 1_000_000, Duration::from_secs(60)).await;
        });

        let a_socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let b_socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let a_id = peer();
        let b_id = peer();

        register(&a_socket, relay_addr, a_id).await.unwrap();
        register(&b_socket, relay_addr, b_id).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;

        forward(&a_socket, relay_addr, b_id, b"hi through relay".to_vec())
            .await
            .unwrap();

        let (from, payload) = recv_delivered(&b_socket, relay_addr).await.unwrap();
        assert_eq!(from, a_id);
        assert_eq!(payload, b"hi through relay");
    }

    #[tokio::test]
    async fn relay_enforces_byte_cap_across_forwards() {
        let relay_socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let relay_addr = relay_socket.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = run_relay_node(&relay_socket, 10, Duration::from_secs(60)).await;
        });

        let a_socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let b_socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let a_id = peer();
        let b_id = peer();
        register(&a_socket, relay_addr, a_id).await.unwrap();
        register(&b_socket, relay_addr, b_id).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;

        // First forward (5 bytes) fits under the 10-byte cap and is delivered.
        forward(&a_socket, relay_addr, b_id, b"12345".to_vec())
            .await
            .unwrap();
        let (_, payload) = recv_delivered(&b_socket, relay_addr).await.unwrap();
        assert_eq!(payload, b"12345");

        // Second forward (10 more bytes) would push total emitted past the
        // 10-byte cap, so the relay must drop it instead of forwarding.
        forward(&a_socket, relay_addr, b_id, b"0123456789".to_vec())
            .await
            .unwrap();
        let result = tokio::time::timeout(
            Duration::from_millis(200),
            recv_delivered(&b_socket, relay_addr),
        )
        .await;
        assert!(result.is_err(), "over-cap forward should have been dropped");
    }
}
