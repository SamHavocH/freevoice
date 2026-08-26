//! Integration test: real async UDP I/O against a hand-rolled NAT simulator,
//! exercising the exact `transport::hole_punch` function used in production.
//!
//! Each simulated peer learns its own "advertised address" against a
//! rendezvous destination (standing in for whatever signaling/relay channel
//! carried the peers' addresses to each other) that is DIFFERENT from the
//! destination it actually punches to. That mismatch is harmless for cone
//! NATs (which reuse one external port for every destination) and fatal for
//! symmetric NATs (which open a fresh port per destination) — which is
//! exactly the real-world property that makes symmetric-to-symmetric direct
//! connections impossible and full-cone-to-full-cone connections trivial.

use freevoice_net::holepunch::dial_delay;
use freevoice_net::transport::{hole_punch, Datagram, TransportError};
use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::UdpSocket;
use tokio::sync::Mutex;

#[derive(Clone, Copy, PartialEq, Eq)]
enum NatKind {
    FullCone,
    Symmetric,
}

/// One mapping: the external socket, and (for symmetric NATs) the single
/// destination it's allowed to exchange traffic with.
struct Mapping {
    socket: Arc<UdpSocket>,
    restricted_to: Option<SocketAddr>,
}

struct SimulatedNat {
    kind: NatKind,
    mappings: Mutex<Vec<Mapping>>,
}

impl SimulatedNat {
    async fn new(kind: NatKind) -> Self {
        let nat = Self {
            kind,
            mappings: Mutex::new(Vec::new()),
        };
        if kind == NatKind::FullCone {
            // One shared external port for every destination, opened eagerly.
            let socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
            nat.mappings.lock().await.push(Mapping {
                socket,
                restricted_to: None,
            });
        }
        nat
    }

    /// The address a given destination would observe us at. For full-cone
    /// this is the same for every destination; for symmetric it allocates
    /// (or reuses) a fresh mapping dedicated to that destination.
    async fn advertised_address_for(&self, dest: SocketAddr) -> SocketAddr {
        self.mapping_for(dest).await.local_addr().unwrap()
    }

    async fn mapping_for(&self, dest: SocketAddr) -> Arc<UdpSocket> {
        let mut mappings = self.mappings.lock().await;
        match self.kind {
            NatKind::FullCone => mappings[0].socket.clone(),
            NatKind::Symmetric => {
                if let Some(m) = mappings.iter().find(|m| m.restricted_to == Some(dest)) {
                    return m.socket.clone();
                }
                let socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
                mappings.push(Mapping {
                    socket: socket.clone(),
                    restricted_to: Some(dest),
                });
                socket
            }
        }
    }
}

impl Datagram for SimulatedNat {
    async fn send_to(&self, buf: &[u8], addr: SocketAddr) -> io::Result<usize> {
        let socket = self.mapping_for(addr).await;
        socket.send_to(buf, addr).await
    }

    async fn recv_from(&self, buf: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        loop {
            let sockets: Vec<Mapping> = {
                let guard = self.mappings.lock().await;
                guard
                    .iter()
                    .map(|m| Mapping {
                        socket: m.socket.clone(),
                        restricted_to: m.restricted_to,
                    })
                    .collect()
            };
            for mapping in &sockets {
                match mapping.socket.try_recv_from(buf) {
                    Ok((n, from)) => {
                        let accepted = match mapping.restricted_to {
                            // Symmetric mapping: a real NAT only forwards
                            // inbound traffic from the destination the
                            // mapping was opened for.
                            Some(expected) => from == expected,
                            // Full-cone mapping: accepts from anyone.
                            None => true,
                        };
                        if accepted {
                            return Ok((n, from));
                        }
                        // Filtered by the simulated NAT: keep polling.
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                    Err(e) => return Err(e),
                }
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }
}

const NONCE: u64 = 42;
const RTT: Duration = Duration::from_millis(20);
const PUNCH_TIMEOUT: Duration = Duration::from_millis(500);

/// Standing in for the address each peer's signaling/rendezvous channel
/// would have seen them from — deliberately a different destination than
/// the peer they'll actually punch to.
fn rendezvous_addr() -> SocketAddr {
    "127.0.0.1:9".parse().unwrap()
}

async fn run_punch(nat: Arc<SimulatedNat>, peer_addr: SocketAddr) -> Result<(), TransportError> {
    tokio::time::sleep(dial_delay(RTT)).await;
    hole_punch(nat.as_ref(), peer_addr, NONCE, PUNCH_TIMEOUT).await
}

#[tokio::test]
async fn full_cone_to_full_cone_connects_directly() {
    let nat_a = Arc::new(SimulatedNat::new(NatKind::FullCone).await);
    let nat_b = Arc::new(SimulatedNat::new(NatKind::FullCone).await);

    let addr_a = nat_a.advertised_address_for(rendezvous_addr()).await;
    let addr_b = nat_b.advertised_address_for(rendezvous_addr()).await;

    let (res_a, res_b) = tokio::join!(
        run_punch(nat_a.clone(), addr_b),
        run_punch(nat_b.clone(), addr_a),
    );

    assert!(res_a.is_ok(), "A failed to punch through: {res_a:?}");
    assert!(res_b.is_ok(), "B failed to punch through: {res_b:?}");
}

#[tokio::test]
async fn symmetric_to_symmetric_cannot_connect_directly() {
    let nat_a = Arc::new(SimulatedNat::new(NatKind::Symmetric).await);
    let nat_b = Arc::new(SimulatedNat::new(NatKind::Symmetric).await);

    // Each peer's advertised address is only valid for the rendezvous
    // destination — a symmetric NAT opens a distinct, unpredictable port
    // for the real peer, so this address is stale by the time punching
    // starts. This is the whole reason symmetric-to-symmetric needs relay.
    let addr_a = nat_a.advertised_address_for(rendezvous_addr()).await;
    let addr_b = nat_b.advertised_address_for(rendezvous_addr()).await;

    let (res_a, res_b) = tokio::join!(
        run_punch(nat_a.clone(), addr_b),
        run_punch(nat_b.clone(), addr_a),
    );

    assert!(matches!(res_a, Err(TransportError::PunchTimedOut)));
    assert!(matches!(res_b, Err(TransportError::PunchTimedOut)));
}
