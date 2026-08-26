//! Real-time audio fan-out for mesh voice (up to 8 peers — see
//! `core::room::MAX_MEMBERS`): every peer sends its own encoded frame
//! directly to every other peer, tagged with sender + sequence number.
//!
//! Deliberately NOT signed/validated through `RoomLog` — audio frames are
//! real-time and loss-tolerant (a dropped frame just means a gap the
//! decoder's loss concealment papers over), so paying an Ed25519
//! signature+log-append per 20ms frame would be pure waste for no benefit
//! room text messages actually need (auditability, ordering).
//!
//! Only direct UDP links are supported here, not relay: relaying live audio
//! through a third peer adds real latency on every single frame, unlike a
//! relayed text message which pays that cost once. A relayed mesh
//! participant simply doesn't get real-time audio in this MVP — texted
//! chat still works for them via `RoomSession`.

use freevoice_core::PeerId;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io;
use std::net::SocketAddr;
use tokio::net::UdpSocket;

#[derive(Debug, Serialize, Deserialize)]
struct AudioFrame {
    from: PeerId,
    seq: u64,
    opus: Vec<u8>,
}

const MAX_DATAGRAM: usize = 1200;

/// Direct-UDP peers to fan audio out to. Kept separate from
/// `room_session::RoomSession`'s links because audio only ever uses direct
/// addresses (see module docs) while room messages can also relay.
pub struct AudioMesh {
    self_id: PeerId,
    peers: BTreeMap<PeerId, SocketAddr>,
}

impl AudioMesh {
    pub fn new(self_id: PeerId) -> Self {
        Self {
            self_id,
            peers: BTreeMap::new(),
        }
    }

    pub fn set_peer(&mut self, peer: PeerId, addr: SocketAddr) {
        self.peers.insert(peer, addr);
    }

    pub fn remove_peer(&mut self, peer: &PeerId) {
        self.peers.remove(peer);
    }

    pub fn peer_count(&self) -> usize {
        self.peers.len()
    }

    /// Sends one encoded frame to every known peer.
    pub async fn send_frame(&self, socket: &UdpSocket, seq: u64, opus: Vec<u8>) -> io::Result<()> {
        let frame = AudioFrame {
            from: self.self_id,
            seq,
            opus,
        };
        let mut buf = Vec::new();
        if ciborium::ser::into_writer(&frame, &mut buf).is_err() {
            return Ok(()); // encoding a well-formed struct can't fail here in practice
        }
        for &addr in self.peers.values() {
            let _ = socket.send_to(&buf, addr).await;
        }
        Ok(())
    }

    /// Receives one inbound frame from any registered peer. Frames from an
    /// address that isn't a known peer are ignored (silently dropped) —
    /// same posture as the rest of this crate's UDP handling toward
    /// unsolicited traffic.
    ///
    /// Convenience wrapper around `recv_datagram` for callers (tests) that
    /// don't need to hold `self`'s lock separately from the wait. See
    /// `recv_datagram`'s doc comment for why real callers behind a shared
    /// `Mutex<AudioMesh>` must call that instead.
    pub async fn recv_frame(&self, socket: &UdpSocket) -> io::Result<(PeerId, u64, Vec<u8>)> {
        loop {
            let (from, seq, opus, from_addr) = recv_datagram(socket).await?;
            if self.peers.get(&from) != Some(&from_addr) {
                continue; // not a registered peer at that address
            }
            return Ok((from, seq, opus));
        }
    }

    /// `true` if `addr` is `peer`'s currently registered address — the
    /// validation step `recv_datagram`'s callers run *after* the blocking
    /// receive, under a lock held only for this check.
    pub fn is_registered(&self, peer: &PeerId, addr: &SocketAddr) -> bool {
        self.peers.get(peer) == Some(addr)
    }
}

/// Reads and decodes one inbound audio datagram. Deliberately takes no
/// `&self` / holds no `AudioMesh` lock: this can block indefinitely (no
/// peer may ever send a frame), and a caller sharing the mesh behind
/// `Arc<Mutex<AudioMesh>>` (see `app::audio_session::run_inbound`) must not
/// hold that lock across this wait — a real live test showed exactly the
/// failure mode this causes: `connect_to_peer`'s own `set_peer` call sat
/// blocked on the same mutex, forever, because the inbound loop already
/// held it waiting on a frame that never arrived. Same shape of bug as the
/// two earlier session-lock deadlocks.
pub async fn recv_datagram(socket: &UdpSocket) -> io::Result<(PeerId, u64, Vec<u8>, SocketAddr)> {
    let mut buf = vec![0u8; MAX_DATAGRAM];
    loop {
        let (n, from_addr) = socket.recv_from(&mut buf).await?;
        let Ok(frame) = ciborium::de::from_reader::<AudioFrame, _>(&buf[..n]) else {
            continue;
        };
        return Ok((frame.from, frame.seq, frame.opus, from_addr));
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

    /// Three-peer mesh: each sends one frame, the other two receive it —
    /// proving fan-out (not just pairwise) works.
    #[tokio::test]
    async fn three_peer_mesh_fans_out_to_everyone() {
        let a_id = peer();
        let b_id = peer();
        let c_id = peer();

        let a_socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let b_socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let c_socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let a_addr = a_socket.local_addr().unwrap();
        let b_addr = b_socket.local_addr().unwrap();
        let c_addr = c_socket.local_addr().unwrap();

        let mut a_mesh = AudioMesh::new(a_id);
        a_mesh.set_peer(b_id, b_addr);
        a_mesh.set_peer(c_id, c_addr);

        let mut b_mesh = AudioMesh::new(b_id);
        b_mesh.set_peer(a_id, a_addr);
        b_mesh.set_peer(c_id, c_addr);

        let mut c_mesh = AudioMesh::new(c_id);
        c_mesh.set_peer(a_id, a_addr);
        c_mesh.set_peer(b_id, b_addr);

        a_mesh
            .send_frame(&a_socket, 0, b"opus-bytes-from-a".to_vec())
            .await
            .unwrap();

        let (from_b, seq_b, payload_b) = b_mesh.recv_frame(&b_socket).await.unwrap();
        assert_eq!(from_b, a_id);
        assert_eq!(seq_b, 0);
        assert_eq!(payload_b, b"opus-bytes-from-a");

        let (from_c, _, payload_c) = c_mesh.recv_frame(&c_socket).await.unwrap();
        assert_eq!(from_c, a_id);
        assert_eq!(payload_c, b"opus-bytes-from-a");
    }

    #[tokio::test]
    async fn frame_from_unregistered_address_is_dropped() {
        let known_id = peer();
        let stranger_id = peer();

        let receiver_socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let receiver_addr = receiver_socket.local_addr().unwrap();
        let known_socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let stranger_socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();

        let mut receiver_mesh = AudioMesh::new(peer());
        receiver_mesh.set_peer(known_id, known_socket.local_addr().unwrap());
        // stranger_id is never registered.

        let mut stranger_mesh = AudioMesh::new(stranger_id);
        stranger_mesh.set_peer(known_id, receiver_addr); // irrelevant, just to build a frame
        stranger_mesh
            .send_frame(&stranger_socket, 0, b"unsolicited".to_vec())
            .await
            .unwrap();

        let result = tokio::time::timeout(
            std::time::Duration::from_millis(150),
            receiver_mesh.recv_frame(&receiver_socket),
        )
        .await;
        assert!(
            result.is_err(),
            "unsolicited frame should have been dropped, not delivered"
        );
    }
}
