//! Ties `freevoice_core::RoomLog` (validated local state) to the network:
//! posting a message signs it, appends it locally, and broadcasts it to
//! every known peer in the room — direct UDP if reachable, through a relay
//! otherwise. Receiving is the mirror: decode bytes off the wire into an
//! `Entry` and feed it to the same validation `RoomLog::append` already
//! does for locally-created entries, so remote and local messages are held
//! to the identical rule.

use crate::relay_node;
use ed25519_dalek::SigningKey;
use freevoice_core::log::{self, Entry, LogError};
use freevoice_core::message::{self, MessageContent};
use freevoice_core::reorder_buffer::ReorderBuffer;
use freevoice_core::room::Room;
use freevoice_core::room_log::{RoomLog, RoomLogError};
use freevoice_core::PeerId;
use std::collections::BTreeMap;
use std::io;
use std::net::SocketAddr;
use thiserror::Error;
use tokio::net::UdpSocket;

#[derive(Debug, Error)]
pub enum SessionError {
    #[error(transparent)]
    RoomLog(#[from] RoomLogError),
    #[error(transparent)]
    Log(#[from] LogError),
    #[error("couldn't encode message body: {0}")]
    Message(#[from] freevoice_core::message::MessageError),
    #[error("couldn't encode entry for the wire: {0}")]
    Encode(#[from] ciborium::ser::Error<io::Error>),
    #[error("couldn't decode entry from the wire: {0}")]
    Decode(#[from] ciborium::de::Error<io::Error>),
}

/// How to reach a peer once a connection has been established (see
/// `connection::establish`) — direct UDP address, or a relay's address to
/// forward through.
#[derive(Clone, Copy, Debug)]
pub enum PeerLink {
    Direct(SocketAddr),
    Relayed(SocketAddr),
}

pub struct RoomSession {
    log: RoomLog,
    self_id: PeerId,
    self_key: SigningKey,
    links: BTreeMap<PeerId, PeerLink>,
    reorder: ReorderBuffer,
}

impl RoomSession {
    pub fn new(room: Room, self_key: SigningKey) -> Self {
        let self_id = PeerId(self_key.verifying_key());
        Self {
            log: RoomLog::new(room),
            self_id,
            self_key,
            links: BTreeMap::new(),
            reorder: ReorderBuffer::new(),
        }
    }

    pub fn room(&self) -> &Room {
        self.log.room()
    }

    pub fn entries(&self) -> &[Entry] {
        self.log.entries()
    }

    pub fn set_link(&mut self, peer: PeerId, link: PeerLink) {
        self.links.insert(peer, link);
    }

    fn next_seq(&self) -> u64 {
        self.log
            .entries()
            .iter()
            .rev()
            .find(|e| e.author == self.self_id)
            .map(|e| e.seq + 1)
            .unwrap_or(0)
    }

    /// Signs `content` as a new entry, validates and appends it to the
    /// local log (via `RoomLog::append` — the same rule remote entries go
    /// through), and returns the entry ready for [`Self::broadcast`].
    /// Rejected content (e.g. posting `Text` before this peer has joined)
    /// never gets signed into a seq number that then goes to waste.
    pub fn post(&mut self, content: MessageContent) -> Result<Entry, SessionError> {
        let body = message::MessageBody {
            room: self.log.room().id,
            content,
        };
        let bytes = message::encode_body(&body)?;
        let entry = log::sign_entry(&self.self_key, self.next_seq(), bytes)?;
        self.log.append(entry.clone())?;
        Ok(entry)
    }

    /// Sends `entry` to every peer with a known link.
    pub async fn broadcast(&self, socket: &UdpSocket, entry: &Entry) -> Result<(), SessionError> {
        let mut buf = Vec::new();
        ciborium::ser::into_writer(entry, &mut buf)?;
        if self.links.is_empty() {
            tracing::warn!(
                seq = entry.seq,
                "broadcast: no links registered, entry goes nowhere"
            );
        }
        for (&peer, link) in &self.links {
            match *link {
                PeerLink::Direct(addr) => {
                    tracing::debug!(%peer, %addr, seq = entry.seq, "broadcast: sending direct");
                    if let Err(e) = socket.send_to(&buf, addr).await {
                        tracing::warn!(%peer, %addr, error = %e, "broadcast: send_to failed");
                    }
                }
                PeerLink::Relayed(relay_addr) => {
                    tracing::debug!(%peer, %relay_addr, seq = entry.seq, "broadcast: sending via relay");
                    if let Err(e) = relay_node::forward(socket, relay_addr, peer, buf.clone()).await
                    {
                        tracing::warn!(%peer, %relay_addr, error = %e, "broadcast: relay forward failed");
                    }
                }
            }
        }
        Ok(())
    }

    /// Applies a remote entry received off the wire. UDP doesn't guarantee
    /// order, so this routes through `ReorderBuffer` first: an entry that
    /// arrives ahead of its author's expected sequence is buffered (not an
    /// error) rather than rejected, and released — along with anything
    /// else it was blocking — once the gap fills. Whatever comes out ready
    /// is applied through the same `RoomLog::append` validation a
    /// locally-posted entry gets.
    pub fn receive_bytes(&mut self, bytes: &[u8]) -> Result<(), SessionError> {
        let entry: Entry = ciborium::de::from_reader(bytes)?;
        tracing::debug!(author = %entry.author, seq = entry.seq, "receive_bytes: decoded entry");
        let expected = self.log.next_seq_for(&entry.author);
        for ready in self.reorder.accept(expected, entry) {
            self.log.append(ready)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::SigningKey;
    use rand::rngs::OsRng;
    use std::time::Duration;

    fn keypair() -> (SigningKey, PeerId) {
        let sk = SigningKey::generate(&mut OsRng);
        let id = PeerId(sk.verifying_key());
        (sk, id)
    }

    /// End-to-end: Alice creates a room, Bob joins it, and both post text —
    /// real UDP sockets on loopback, real signing/validation on both sides,
    /// both logs converging to the same view.
    #[tokio::test]
    async fn two_peers_converge_over_real_udp() {
        let (alice_key, alice_id) = keypair();
        let (bob_key, bob_id) = keypair();

        let room = Room::new(alice_id);
        let room_id = room.id;
        let mut alice = RoomSession::new(room, alice_key);
        let mut bob = RoomSession::new(Room::joining(room_id, alice_id), bob_key);

        let alice_socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let bob_socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let alice_addr = alice_socket.local_addr().unwrap();
        let bob_addr = bob_socket.local_addr().unwrap();

        alice.set_link(bob_id, PeerLink::Direct(bob_addr));
        bob.set_link(alice_id, PeerLink::Direct(alice_addr));

        // Bob joins: posts a self-signed Join, broadcasts it, Alice applies it.
        let join = bob.post(MessageContent::Join).unwrap();
        bob.broadcast(&bob_socket, &join).await.unwrap();

        let mut buf = vec![0u8; 2048];
        let (n, _) = alice_socket.recv_from(&mut buf).await.unwrap();
        alice.receive_bytes(&buf[..n]).unwrap();
        assert!(alice.room().contains(&bob_id));

        // Alice posts text, broadcasts, Bob applies it.
        let text = alice.post(MessageContent::Text("oi bob".into())).unwrap();
        alice.broadcast(&alice_socket, &text).await.unwrap();
        let (n, _) = bob_socket.recv_from(&mut buf).await.unwrap();
        bob.receive_bytes(&buf[..n]).unwrap();

        assert_eq!(bob.entries().len(), 2); // bob's own Join + alice's Text
        assert_eq!(bob.entries()[1].author, alice_id);

        // Bob replies; Alice applies it.
        let reply = bob.post(MessageContent::Text("oi alice".into())).unwrap();
        bob.broadcast(&bob_socket, &reply).await.unwrap();
        let (n, _) = alice_socket.recv_from(&mut buf).await.unwrap();
        alice.receive_bytes(&buf[..n]).unwrap();

        // bob's Join (received) + alice's own Text (posted) + bob's reply (received)
        assert_eq!(alice.entries().len(), 3);
    }

    /// UDP doesn't guarantee order. Deliver Bob's two entries to Alice out
    /// of order (his Text — seq 1 — before his Join — seq 0) and confirm
    /// the reorder buffer holds the Text until the Join arrives, then
    /// applies both in the correct order instead of rejecting the Text for
    /// arriving "early" or, worse, permanently stalling Bob's channel.
    #[tokio::test]
    async fn out_of_order_delivery_still_converges() {
        let (alice_key, alice_id) = keypair();
        let (bob_key, bob_id) = keypair();

        let room = Room::new(alice_id);
        let room_id = room.id;
        let mut alice = RoomSession::new(room, alice_key);
        let mut bob = RoomSession::new(Room::joining(room_id, alice_id), bob_key);

        let join = bob.post(MessageContent::Join).unwrap();
        let text = bob.post(MessageContent::Text("oi".into())).unwrap();

        let mut join_bytes = Vec::new();
        ciborium::ser::into_writer(&join, &mut join_bytes).unwrap();
        let mut text_bytes = Vec::new();
        ciborium::ser::into_writer(&text, &mut text_bytes).unwrap();

        // Text (seq 1) arrives first: buffered, nothing applied yet — Bob
        // isn't even a member of Alice's room view at this point.
        alice.receive_bytes(&text_bytes).unwrap();
        assert!(!alice.room().contains(&bob_id));
        assert_eq!(alice.entries().len(), 0);

        // Join (seq 0) arrives: fills the gap, both entries apply in order.
        alice.receive_bytes(&join_bytes).unwrap();
        assert!(alice.room().contains(&bob_id));
        assert_eq!(alice.entries().len(), 2);
        assert_eq!(alice.entries()[0].seq, 0);
        assert_eq!(alice.entries()[1].seq, 1);
    }

    /// Three peers, not just two: Alice creates the room, Bob and Carol
    /// join, then Alice posts one text message and it must reach both of
    /// them — proving `broadcast` actually fans out to every known link,
    /// not just the first.
    #[tokio::test]
    async fn broadcast_reaches_all_peers_in_a_three_way_room() {
        let (alice_key, alice_id) = keypair();
        let (bob_key, bob_id) = keypair();
        let (carol_key, carol_id) = keypair();

        let room = Room::new(alice_id);
        let room_id = room.id;
        let mut alice = RoomSession::new(room, alice_key);
        let mut bob = RoomSession::new(Room::joining(room_id, alice_id), bob_key);
        let mut carol = RoomSession::new(Room::joining(room_id, alice_id), carol_key);

        let alice_socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let bob_socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let carol_socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let alice_addr = alice_socket.local_addr().unwrap();
        let bob_addr = bob_socket.local_addr().unwrap();
        let carol_addr = carol_socket.local_addr().unwrap();

        // Alice knows both; Bob and Carol only need to reach Alice for this
        // test (their joins are delivered to her, not fanned out to each
        // other — mesh membership propagation beyond the sender is a
        // separate concern from broadcast fan-out, which is what's under
        // test here).
        alice.set_link(bob_id, PeerLink::Direct(bob_addr));
        alice.set_link(carol_id, PeerLink::Direct(carol_addr));
        bob.set_link(alice_id, PeerLink::Direct(alice_addr));
        carol.set_link(alice_id, PeerLink::Direct(alice_addr));

        let mut buf = vec![0u8; 2048];

        let bob_join = bob.post(MessageContent::Join).unwrap();
        bob.broadcast(&bob_socket, &bob_join).await.unwrap();
        let (n, _) = alice_socket.recv_from(&mut buf).await.unwrap();
        alice.receive_bytes(&buf[..n]).unwrap();

        let carol_join = carol.post(MessageContent::Join).unwrap();
        carol.broadcast(&carol_socket, &carol_join).await.unwrap();
        let (n, _) = alice_socket.recv_from(&mut buf).await.unwrap();
        alice.receive_bytes(&buf[..n]).unwrap();

        assert!(alice.room().contains(&bob_id));
        assert!(alice.room().contains(&carol_id));

        let announcement = alice
            .post(MessageContent::Text("bem-vindos".into()))
            .unwrap();
        alice.broadcast(&alice_socket, &announcement).await.unwrap();

        let (n, _) = bob_socket.recv_from(&mut buf).await.unwrap();
        bob.receive_bytes(&buf[..n]).unwrap();
        let (n, _) = carol_socket.recv_from(&mut buf).await.unwrap();
        carol.receive_bytes(&buf[..n]).unwrap();

        assert_eq!(bob.entries().last().unwrap().author, alice_id);
        assert_eq!(carol.entries().last().unwrap().author, alice_id);
    }

    #[tokio::test]
    async fn broadcast_through_a_live_relay_reaches_the_other_peer() {
        let (alice_key, alice_id) = keypair();
        let (bob_key, bob_id) = keypair();

        let room = Room::new(alice_id);
        let room_id = room.id;
        let mut alice = RoomSession::new(room, alice_key);
        let mut bob = RoomSession::new(Room::joining(room_id, alice_id), bob_key);

        let relay_socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let relay_addr = relay_socket.local_addr().unwrap();
        tokio::spawn(async move {
            let _ =
                relay_node::run_relay_node(&relay_socket, 1_000_000, Duration::from_secs(60)).await;
        });

        let alice_socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let bob_socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();

        relay_node::register(&alice_socket, relay_addr, alice_id)
            .await
            .unwrap();
        relay_node::register(&bob_socket, relay_addr, bob_id)
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;

        alice.set_link(bob_id, PeerLink::Relayed(relay_addr));

        let join_for_bob_to_ack = alice
            .post(MessageContent::Text("bem-vindo".into()))
            .unwrap();
        // Alice can only post Text because she's the owner and already a
        // member — no Join needed on her side.
        alice
            .broadcast(&alice_socket, &join_for_bob_to_ack)
            .await
            .unwrap();

        let (from, payload) = relay_node::recv_delivered(&bob_socket, relay_addr)
            .await
            .unwrap();
        assert_eq!(from, alice_id);
        bob.receive_bytes(&payload).unwrap();
        assert_eq!(bob.entries().len(), 1);
    }
}
