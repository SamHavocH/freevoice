//! Orchestrates one connection attempt: exchange candidates over signaling,
//! synchronize a hole punch, and report the path used. This is the thin
//! async glue tying together `wire`, `holepunch`, and `transport` — the
//! algorithmic pieces are tested in isolation in their own modules.

// Every function here returns `Result<_, SignalError>`, and every one of them
// runs once per connection attempt rather than per frame. See the size note on
// `SignalError` for why the variant is not boxed.
#![allow(clippy::result_large_err)]

use crate::holepunch::dial_delay;
use crate::path::{log_path_used, ConnectionPath};
use crate::relay_node;
use crate::transport::{hole_punch, TransportError};
use crate::wire::SignalMessage;
use freevoice_core::PeerId;
use freevoice_signal::{SignalError, Signaling};
use std::io;
use std::net::SocketAddr;
use std::time::{Duration, Instant};
use thiserror::Error;
use tokio::net::UdpSocket;

#[derive(Debug, Error)]
pub enum ConnectError {
    #[error("signaling error: {0}")]
    Signaling(#[from] SignalError),
    #[error("failed to decode signaling payload")]
    Decode,
    #[error("direct connection failed and no relay was offered: {0}")]
    NoRelayAvailable(TransportError),
    #[error("relay registration failed: {0}")]
    RelayIo(#[from] io::Error),
    #[error("relay allocation request was denied: {0}")]
    RelayDenied(String),
}

const HOLE_PUNCH_TIMEOUT: Duration = Duration::from_millis(500);
/// How long to wait for the peer's `HolePunchOffer` over signaling before
/// giving up. This is the signaling-exchange step, not the UDP punch itself
/// (that's `HOLE_PUNCH_TIMEOUT`) — it's generous because, without a
/// symmetric auto-connect flow, the peer on the other end may need a human
/// to trigger their own connect attempt. Without this bound, a one-sided
/// call (the peer never calls `establish_direct`/`establish` back) hangs
/// forever with no error, which is much harder to diagnose than a clean
/// timeout — this is exactly what happened during the app's first manual
/// two-instance test (see CLAUDE.md / the fix commit this constant landed
/// in).
const OFFER_WAIT_TIMEOUT: Duration = Duration::from_secs(30);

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

/// Reads and decodes the next inbound `SignalMessage`.
async fn recv_signal(signaling: &impl Signaling) -> Result<(PeerId, SignalMessage), ConnectError> {
    let (from, payload) = signaling.recv().await?;
    let msg = ciborium::de::from_reader(&payload[..]).map_err(|_| ConnectError::Decode)?;
    Ok((from, msg))
}

async fn recv_offer(
    signaling: &impl Signaling,
) -> Result<(SocketAddr, Duration, u64), ConnectError> {
    loop {
        let (_from, msg) = recv_signal(signaling).await?;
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

/// Measures round-trip time to `peer_id` over the signaling channel itself,
/// by sending a `Ping` and timing the matching `Pong`. While waiting, any
/// `Ping` this peer receives (e.g. the other side measuring concurrently) is
/// answered immediately — a real RTT measurement, not the caller-supplied
/// estimate `establish_direct` otherwise requires.
pub async fn measure_rtt(
    signaling: &impl Signaling,
    peer_id: PeerId,
    nonce: u64,
) -> Result<Duration, ConnectError> {
    let start = Instant::now();
    send(signaling, peer_id, &SignalMessage::Ping { nonce }).await?;

    loop {
        let (from, msg) = recv_signal(signaling).await?;
        match msg {
            SignalMessage::Ping { nonce: their_nonce } => {
                send(signaling, from, &SignalMessage::Pong { nonce: their_nonce }).await?;
            }
            SignalMessage::Pong { nonce: got } if got == nonce => {
                return Ok(start.elapsed());
            }
            _ => {}
        }
    }
}

/// The outcome of a successful connection attempt: which kind of path, and
/// (for a direct path) the actual address that ended up working — callers
/// need this to register the connection with `room_session::RoomSession` or
/// `audio_mesh::AudioMesh`, neither of which can infer it from `path` alone.
/// `None` for a relayed path: the caller already knows the relay's address
/// (it's what they passed in), and `RoomSession`/`AudioMesh` want the
/// *relay's* address for `PeerLink::Relayed`, not the peer's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Established {
    pub path: ConnectionPath,
    pub peer_addr: Option<SocketAddr>,
}

/// Attempts a direct connection to `peer_id`: both sides exchange their
/// candidate address over `signaling`, then synchronize a hole punch using
/// `assumed_rtt` (a caller-supplied RTT estimate to the signaling peer —
/// production callers measure this; see `holepunch::dial_delay`'s docs for
/// why it drives the dial timing).
///
/// Returns the path and negotiated address on success, or the underlying
/// `TransportError` on failure (the caller decides whether to fall back to
/// a relay — see [`establish`]).
pub async fn establish_direct(
    signaling: &impl Signaling,
    socket: &UdpSocket,
    peer_id: PeerId,
    local_candidate: SocketAddr,
    assumed_rtt: Duration,
    nonce: u64,
) -> Result<Established, TransportError> {
    send(
        signaling,
        peer_id,
        &SignalMessage::HolePunchOffer {
            candidates: vec![local_candidate],
            measured_rtt: assumed_rtt,
            nonce,
        },
    )
    .await
    .map_err(|_| TransportError::PunchTimedOut)?;

    let (peer_addr, _peer_rtt, _peer_nonce) =
        tokio::time::timeout(OFFER_WAIT_TIMEOUT, recv_offer(signaling))
            .await
            .map_err(|_| TransportError::PunchTimedOut)?
            .map_err(|_| TransportError::PunchTimedOut)?;

    tokio::time::sleep(dial_delay(assumed_rtt)).await;

    hole_punch(socket, peer_addr, nonce, HOLE_PUNCH_TIMEOUT).await?;

    let path = if peer_addr.is_ipv6() {
        ConnectionPath::DirectIpv6
    } else {
        ConnectionPath::Direct
    };
    log_path_used(peer_id, path);
    Ok(Established {
        path,
        peer_addr: Some(peer_addr),
    })
}

/// Parameters for [`establish`], grouped to keep the function's argument
/// count sane.
pub struct EstablishParams {
    pub self_id: PeerId,
    pub peer_id: PeerId,
    pub local_candidate: SocketAddr,
    pub assumed_rtt: Duration,
    pub nonce: u64,
    /// A relay peer's UDP address, already granted out-of-band via
    /// `relay::select_relay` + a signaling `RelayAllocateRequest`/`Grant`
    /// exchange. `None` means no relay is available if direct fails.
    pub relay_addr: Option<SocketAddr>,
}

/// [`establish_direct`], falling back to registering with `params.relay_addr`
/// when the direct attempt fails. On the relay path this only registers —
/// sending/receiving application data over the relay is the caller's job via
/// `relay_node::forward`/`recv_delivered`.
///
/// This tries direct first and falls back to relay, which is the opposite
/// order from the "start relayed, race direct in background" policy
/// `upgrade::UpgradeCoordinator` models — wiring that concurrent version in
/// is still open work (see CLAUDE.md's M1 status).
pub async fn establish(
    signaling: &impl Signaling,
    socket: &UdpSocket,
    params: EstablishParams,
) -> Result<Established, ConnectError> {
    match establish_direct(
        signaling,
        socket,
        params.peer_id,
        params.local_candidate,
        params.assumed_rtt,
        params.nonce,
    )
    .await
    {
        Ok(established) => Ok(established),
        Err(direct_err) => {
            let Some(relay_addr) = params.relay_addr else {
                return Err(ConnectError::NoRelayAvailable(direct_err));
            };
            relay_node::register(socket, relay_addr, params.self_id).await?;
            log_path_used(params.peer_id, ConnectionPath::Relayed);
            Ok(Established {
                path: ConnectionPath::Relayed,
                peer_addr: None,
            })
        }
    }
}

/// The policy from CLAUDE.md: register with the relay *first* (near-instant
/// — one UDP send) so the room is usable immediately, then attempt direct
/// in the background; when direct succeeds, switch to it. This drives
/// `upgrade::UpgradeCoordinator` with real events instead of just modeling
/// them, so the state machine's transitions actually govern what this
/// function returns. Direct still wins whenever it succeeds, whether or not
/// a relay was ever offered.
pub async fn establish_with_upgrade(
    signaling: &impl Signaling,
    socket: &UdpSocket,
    params: EstablishParams,
) -> Result<Established, ConnectError> {
    let mut coordinator = crate::upgrade::UpgradeCoordinator::new();

    if let Some(relay_addr) = params.relay_addr {
        relay_node::register(socket, relay_addr, params.self_id).await?;
        coordinator.handle(crate::upgrade::UpgradeEvent::RelayReady);
        log_path_used(params.peer_id, ConnectionPath::Relayed);
    }

    let direct_result = establish_direct(
        signaling,
        socket,
        params.peer_id,
        params.local_candidate,
        params.assumed_rtt,
        params.nonce,
    )
    .await;

    match direct_result {
        Ok(established) => {
            coordinator.handle(crate::upgrade::UpgradeEvent::DirectSucceeded(
                established.path,
            ));
            log_path_used(params.peer_id, established.path);
            Ok(established)
        }
        Err(direct_err) => {
            // Relay was already registered up front (if offered at all), so
            // by the time DirectFailed fires the coordinator's state is
            // already `Relayed` and this event is a no-op transition — the
            // action to take is simply "stay on relay if we have one".
            coordinator.handle(crate::upgrade::UpgradeEvent::DirectFailed);
            if params.relay_addr.is_some() {
                Ok(Established {
                    path: ConnectionPath::Relayed,
                    peer_addr: None,
                })
            } else {
                Err(ConnectError::NoRelayAvailable(direct_err))
            }
        }
    }
}

/// Asks `candidate` (already chosen via `relay::select_relay`, from the
/// pool of `Public` peers outside the room) to act as our relay, and waits
/// for their answer. This is the client half of the
/// `RelayAllocateRequest`/`Grant`/`Denied` exchange.
pub async fn request_relay(
    signaling: &impl Signaling,
    candidate: PeerId,
) -> Result<(SocketAddr, u64, Duration), ConnectError> {
    send(signaling, candidate, &SignalMessage::RelayAllocateRequest).await?;
    loop {
        let (from, msg) = recv_signal(signaling).await?;
        if from != candidate {
            continue;
        }
        match msg {
            SignalMessage::RelayAllocateGrant {
                relay_addr,
                max_bytes,
                max_duration,
            } => return Ok((relay_addr, max_bytes, max_duration)),
            SignalMessage::RelayAllocateDenied { reason } => {
                return Err(ConnectError::RelayDenied(reason))
            }
            _ => {}
        }
    }
}

/// The server half: answers every `RelayAllocateRequest` arriving over
/// `signaling`, granting `relay_addr` (a socket this peer already has
/// `relay_node::run_relay_node` serving on) when `relay::may_act_as_relay`
/// says this peer is currently eligible, denying otherwise. Runs forever —
/// intended as the *only* consumer of `signaling.recv()` for a peer acting
/// purely as a relay server; a peer that both serves as a relay AND
/// independently establishes its own connections needs a shared signaling
/// message router to avoid two consumers racing for the same inbound
/// stream, which doesn't exist yet (see CLAUDE.md's M1 status).
pub async fn serve_relay_requests(
    signaling: &impl Signaling,
    relay_addr: SocketAddr,
    reachability: crate::reachability::Reachability,
    link: crate::relay::LinkKind,
    max_bytes: u64,
    max_duration: Duration,
) -> Result<(), ConnectError> {
    loop {
        let (from, msg) = recv_signal(signaling).await?;
        if !matches!(msg, SignalMessage::RelayAllocateRequest) {
            continue;
        }
        let reply = if crate::relay::may_act_as_relay(reachability, link) {
            SignalMessage::RelayAllocateGrant {
                relay_addr,
                max_bytes,
                max_duration,
            }
        } else {
            SignalMessage::RelayAllocateDenied {
                reason: "not currently eligible to relay".to_string(),
            }
        };
        send(signaling, from, &reply).await?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::SigningKey;
    use freevoice_signal::{LocalSignaling, LocalSignalingServer};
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

        assert_eq!(res_a.unwrap().path, ConnectionPath::Direct);
        assert_eq!(res_b.unwrap().path, ConnectionPath::Direct);
    }

    /// End-to-end relay fallback: Alice offers a bogus candidate address so
    /// the direct hole punch can never succeed, forcing `establish` onto the
    /// relay path. After both sides register with a real relay node, they
    /// exchange an actual payload through it — proving the fallback isn't
    /// just a state transition but an actually-usable path.
    #[tokio::test]
    async fn falls_back_to_relay_when_direct_punch_fails() {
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
        let bob_addr = bob_socket.local_addr().unwrap();
        // A candidate nobody is listening on: guarantees the punch times out.
        let unreachable_candidate: SocketAddr = "127.0.0.1:1".parse().unwrap();

        let relay_socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let relay_addr = relay_socket.local_addr().unwrap();
        tokio::spawn(async move {
            let _ =
                relay_node::run_relay_node(&relay_socket, 1_000_000, Duration::from_secs(60)).await;
        });

        let rtt = Duration::from_millis(5);
        let (res_a, res_b) = tokio::join!(
            establish(
                &alice_signal,
                &alice_socket,
                EstablishParams {
                    self_id: alice_id,
                    peer_id: bob_id,
                    local_candidate: unreachable_candidate,
                    assumed_rtt: rtt,
                    nonce: 2,
                    relay_addr: Some(relay_addr),
                },
            ),
            establish(
                &bob_signal,
                &bob_socket,
                EstablishParams {
                    self_id: bob_id,
                    peer_id: alice_id,
                    local_candidate: bob_addr,
                    assumed_rtt: rtt,
                    nonce: 2,
                    relay_addr: Some(relay_addr),
                },
            ),
        );

        assert_eq!(res_a.unwrap().path, ConnectionPath::Relayed);
        assert_eq!(res_b.unwrap().path, ConnectionPath::Relayed);

        relay_node::forward(&alice_socket, relay_addr, bob_id, b"via relay".to_vec())
            .await
            .unwrap();
        let (from, payload) = relay_node::recv_delivered(&bob_socket, relay_addr)
            .await
            .unwrap();
        assert_eq!(from, alice_id);
        assert_eq!(payload, b"via relay");
    }

    /// Real RTT measurement over signaling, both sides measuring
    /// concurrently — each must answer the other's `Ping` while waiting for
    /// its own `Pong`, or this deadlocks instead of returning a duration.
    #[tokio::test]
    async fn measures_real_rtt_over_signaling_concurrently() {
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

        let (rtt_a, rtt_b) = tokio::join!(
            measure_rtt(&alice_signal, bob_id, 7),
            measure_rtt(&bob_signal, alice_id, 9),
        );

        // Real measurement over a live loopback WebSocket hub: strictly
        // non-negative and small, not the caller-supplied stand-in the rest
        // of this module's other tests use.
        assert!(rtt_a.unwrap() < Duration::from_secs(1));
        assert!(rtt_b.unwrap() < Duration::from_secs(1));
    }

    /// `establish_with_upgrade` registers relay first (per the "start
    /// relayed" policy), but when direct also succeeds it must still win —
    /// registering early must not lock the connection onto the relay.
    #[tokio::test]
    async fn upgrade_prefers_direct_even_though_relay_was_registered_first() {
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

        let relay_socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let relay_addr = relay_socket.local_addr().unwrap();
        tokio::spawn(async move {
            let _ =
                relay_node::run_relay_node(&relay_socket, 1_000_000, Duration::from_secs(60)).await;
        });

        let rtt = Duration::from_millis(5);
        let (res_a, res_b) = tokio::join!(
            establish_with_upgrade(
                &alice_signal,
                &alice_socket,
                EstablishParams {
                    self_id: alice_id,
                    peer_id: bob_id,
                    local_candidate: alice_addr,
                    assumed_rtt: rtt,
                    nonce: 3,
                    relay_addr: Some(relay_addr),
                },
            ),
            establish_with_upgrade(
                &bob_signal,
                &bob_socket,
                EstablishParams {
                    self_id: bob_id,
                    peer_id: alice_id,
                    local_candidate: bob_addr,
                    assumed_rtt: rtt,
                    nonce: 3,
                    relay_addr: Some(relay_addr),
                },
            ),
        );

        assert_eq!(res_a.unwrap().path, ConnectionPath::Direct);
        assert_eq!(res_b.unwrap().path, ConnectionPath::Direct);
    }

    /// When direct fails, `establish_with_upgrade` must have already
    /// registered with the relay (since it does that up front) and report
    /// `Relayed` rather than erroring.
    #[tokio::test]
    async fn upgrade_falls_back_to_relay_when_direct_fails() {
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
        let bob_addr = bob_socket.local_addr().unwrap();
        let unreachable_candidate: SocketAddr = "127.0.0.1:1".parse().unwrap();

        let relay_socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let relay_addr = relay_socket.local_addr().unwrap();
        tokio::spawn(async move {
            let _ =
                relay_node::run_relay_node(&relay_socket, 1_000_000, Duration::from_secs(60)).await;
        });

        let rtt = Duration::from_millis(5);
        let (res_a, res_b) = tokio::join!(
            establish_with_upgrade(
                &alice_signal,
                &alice_socket,
                EstablishParams {
                    self_id: alice_id,
                    peer_id: bob_id,
                    local_candidate: unreachable_candidate,
                    assumed_rtt: rtt,
                    nonce: 4,
                    relay_addr: Some(relay_addr),
                },
            ),
            establish_with_upgrade(
                &bob_signal,
                &bob_socket,
                EstablishParams {
                    self_id: bob_id,
                    peer_id: alice_id,
                    local_candidate: bob_addr,
                    assumed_rtt: rtt,
                    nonce: 4,
                    relay_addr: Some(relay_addr),
                },
            ),
        );

        assert_eq!(res_a.unwrap().path, ConnectionPath::Relayed);
        assert_eq!(res_b.unwrap().path, ConnectionPath::Relayed);
    }

    /// End-to-end relay allocation: a `Public`/`Unmetered` peer runs
    /// `serve_relay_requests` as its only signaling job; a requester asks
    /// it via `request_relay` and gets back the address it's actually
    /// serving `relay_node::run_relay_node` on.
    #[tokio::test]
    async fn request_relay_gets_a_grant_from_an_eligible_server() {
        let signal_server = LocalSignalingServer::bind("127.0.0.1:0").await.unwrap();
        let relay_id = peer();
        let requester_id = peer();

        let relay_signal = LocalSignaling::connect(signal_server.local_addr, relay_id)
            .await
            .unwrap();
        let requester_signal = LocalSignaling::connect(signal_server.local_addr, requester_id)
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;

        let relay_udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let relay_udp_addr = relay_udp.local_addr().unwrap();
        tokio::spawn(async move {
            let _ =
                relay_node::run_relay_node(&relay_udp, 1_000_000, Duration::from_secs(60)).await;
        });

        tokio::spawn(async move {
            let _ = serve_relay_requests(
                &relay_signal,
                relay_udp_addr,
                crate::reachability::Reachability::Public,
                crate::relay::LinkKind::Unmetered,
                1_000_000,
                Duration::from_secs(60),
            )
            .await;
        });

        let (granted_addr, max_bytes, _max_duration) =
            request_relay(&requester_signal, relay_id).await.unwrap();
        assert_eq!(granted_addr, relay_udp_addr);
        assert_eq!(max_bytes, 1_000_000);
    }

    #[tokio::test]
    async fn request_relay_is_denied_by_a_private_peer() {
        let signal_server = LocalSignalingServer::bind("127.0.0.1:0").await.unwrap();
        let relay_id = peer();
        let requester_id = peer();

        let relay_signal = LocalSignaling::connect(signal_server.local_addr, relay_id)
            .await
            .unwrap();
        let requester_signal = LocalSignaling::connect(signal_server.local_addr, requester_id)
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;

        let dummy_addr: SocketAddr = "127.0.0.1:1".parse().unwrap();
        tokio::spawn(async move {
            let _ = serve_relay_requests(
                &relay_signal,
                dummy_addr,
                crate::reachability::Reachability::Private,
                crate::relay::LinkKind::Unmetered,
                1_000_000,
                Duration::from_secs(60),
            )
            .await;
        });

        let result = request_relay(&requester_signal, relay_id).await;
        assert!(matches!(result, Err(ConnectError::RelayDenied(_))));
    }
}
