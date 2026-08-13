//! Wires identity, room state, connectivity, and the mesh audio layer
//! together into one running session. This is the backend the UI drives;
//! it has no UI dependency itself.
//!
//! **Not covered by automated tests beyond "it compiles."** Every piece it
//! composes (`RoomSession`, `AudioMesh`, `connection::establish_with_upgrade`,
//! the audio pipeline) is tested on its own elsewhere in the workspace, but
//! this file's job — running against real peers, real signaling, real
//! hardware — needs a human to actually run the app to verify. See
//! CLAUDE.md's M2/M3 status.
//!
//! `LocalSignaling` (dev-only, see `corrente_signal`) is the only signaling
//! implementation that exists before M4, so that's what this uses.

use anyhow::{Context, Result};
use corrente_core::log::Entry;
use corrente_core::message::MessageContent;
use corrente_core::room::{Room, RoomId};
use corrente_core::PeerId;
use corrente_net::audio_mesh::AudioMesh;
use corrente_net::connection::{self, EstablishParams};
use corrente_net::path::ConnectionPath;
use corrente_net::room_session::{PeerLink, RoomSession};
use corrente_signal::LocalSignaling;
use ed25519_dalek::SigningKey;
use rand::rngs::OsRng;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::UdpSocket;
use tokio::sync::Mutex;

/// `UdpSocket::bind("0.0.0.0:0")` (or `[::]:0`) accepts on every interface,
/// but `local_addr()` then reports that same wildcard address back — which
/// is a *listen* address, not something a peer can ever send a packet *to*.
/// Advertising it verbatim as our dial-back candidate means every punch
/// from the other side goes nowhere, silently. There's no real
/// address-discovery (`corrente_net::identify`) wired in yet — see
/// CLAUDE.md — so for now this substitutes the loopback address, which is
/// at least correct for same-machine dev testing (the only case this app
/// has actually been run against so far).
fn advertisable(addr: SocketAddr) -> SocketAddr {
    if addr.ip().is_unspecified() {
        SocketAddr::new(
            if addr.is_ipv6() {
                std::net::Ipv6Addr::LOCALHOST.into()
            } else {
                std::net::Ipv4Addr::LOCALHOST.into()
            },
            addr.port(),
        )
    } else {
        addr
    }
}

pub struct Session {
    self_id: PeerId,
    /// Shared for the same reason as the sockets below: connecting to a
    /// peer can take up to `connection::OFFER_WAIT_TIMEOUT` (30s) per
    /// attempt, and that network exchange must run *without* holding
    /// `Session`'s own lock — see `ConnectHandles`'s doc comment.
    signaling: Arc<LocalSignaling>,
    room: RoomSession,
    /// Shared so the audio send/receive tasks (see `audio_session.rs`) can
    /// hold their own handle while a connect attempt still registers new
    /// peers as they're negotiated.
    audio_mesh: Arc<Mutex<AudioMesh>>,
    /// Shared for the same reason as `audio_socket`: the room-message
    /// receive loop must be able to block on `recv_from` *without* holding
    /// the `Session` lock the whole time it's waiting for a packet that may
    /// never come — see `Session::apply_room_bytes`'s doc comment for why
    /// that distinction matters.
    room_socket: Arc<UdpSocket>,
    audio_socket: Arc<UdpSocket>,
    /// `Some` only for the room's owner — only they can sign a valid
    /// invitation (see `corrente_core::invite::create`'s trust contract).
    invite_link: Option<String>,
}

impl Session {
    /// Creates a brand-new room, owned by a freshly generated identity.
    pub async fn create_room(signaling_server: SocketAddr) -> Result<Self> {
        let self_key = SigningKey::generate(&mut OsRng);
        let self_id = PeerId(self_key.verifying_key());
        let room = Room::new(self_id);
        Self::connect(signaling_server, self_key, room).await
    }

    /// Joins an existing room using the `(room, owner)` pair from an
    /// already-verified `corrente_core::invite::Invitation`.
    pub async fn join_room(
        signaling_server: SocketAddr,
        room_id: RoomId,
        owner: PeerId,
    ) -> Result<Self> {
        let self_key = SigningKey::generate(&mut OsRng);
        let room = Room::joining(room_id, owner);
        Self::connect(signaling_server, self_key, room).await
    }

    async fn connect(
        signaling_server: SocketAddr,
        self_key: SigningKey,
        room: Room,
    ) -> Result<Self> {
        let self_id = PeerId(self_key.verifying_key());
        let invite_link = (room.owner == self_id)
            .then(|| corrente_core::invite::create(&self_key, room.id, signaling_server).encode_link())
            .transpose()
            .context("encode invite link")?;
        let signaling = LocalSignaling::connect(signaling_server, self_id)
            .await
            .map_err(|e| anyhow::anyhow!("signaling connect failed: {e}"))?;
        let room_socket = UdpSocket::bind("0.0.0.0:0")
            .await
            .context("bind room socket")?;
        let audio_socket = UdpSocket::bind("0.0.0.0:0")
            .await
            .context("bind audio socket")?;
        let room_session = RoomSession::new(room, self_key);
        let audio_mesh = Arc::new(Mutex::new(AudioMesh::new(self_id)));
        Ok(Self {
            self_id,
            signaling: Arc::new(signaling),
            room: room_session,
            audio_mesh,
            room_socket: Arc::new(room_socket),
            audio_socket: Arc::new(audio_socket),
            invite_link,
        })
    }

    pub fn self_id(&self) -> PeerId {
        self.self_id
    }

    pub fn room(&self) -> &Room {
        self.room.room()
    }

    /// The invite link for this room, if we're the owner (only the owner
    /// can sign one — see `invite_link`'s field doc).
    pub fn invite_link(&self) -> Option<&str> {
        self.invite_link.as_deref()
    }

    pub fn entries(&self) -> &[Entry] {
        self.room.entries()
    }

    /// A shared handle to the audio mesh, for the send/receive tasks in
    /// `audio_session.rs` to hold onto independently of `Session` itself.
    pub fn audio_mesh_handle(&self) -> Arc<Mutex<AudioMesh>> {
        self.audio_mesh.clone()
    }

    pub fn audio_socket_handle(&self) -> Arc<UdpSocket> {
        self.audio_socket.clone()
    }

    pub fn room_socket_handle(&self) -> Arc<UdpSocket> {
        self.room_socket.clone()
    }

    /// Everything a connect attempt needs, cloned out of a briefly-locked
    /// `Session` so the actual network exchange (`connect_to_peer`, up to
    /// ~30s per attempt) can run *without* holding the session lock at
    /// all. An earlier version had `connect_to_peer` as a `&mut self`
    /// method held across that whole exchange — a real live test showed
    /// exactly the failure mode this causes: while one side's connect
    /// attempt was in flight, `send_text` on the same session sat blocked
    /// on `.lock().await` with no error and no message ever appearing,
    /// the same shape of bug as the receive-loop deadlock fixed earlier.
    /// Only applying the *result* (`apply_room_link`) needs the lock, and
    /// only briefly.
    pub fn connect_handles(&self) -> ConnectHandles {
        ConnectHandles {
            self_id: self.self_id,
            signaling: self.signaling.clone(),
            room_socket: self.room_socket.clone(),
            audio_socket: self.audio_socket.clone(),
            audio_mesh: self.audio_mesh.clone(),
        }
    }

    /// Posts our own `Join` and broadcasts it — needed before posting
    /// `Text` unless we're the room's owner (who's a member from creation).
    pub async fn join(&mut self) -> Result<()> {
        let entry = self.room.post(MessageContent::Join)?;
        self.room
            .broadcast(self.room_socket.as_ref(), &entry)
            .await?;
        Ok(())
    }

    pub async fn send_text(&mut self, text: String) -> Result<()> {
        let entry = self.room.post(MessageContent::Text(text))?;
        self.room
            .broadcast(self.room_socket.as_ref(), &entry)
            .await?;
        Ok(())
    }

    /// Registers the room-message link resulting from a connect attempt
    /// done via `connect_to_peer` — the lock-holding half of that split.
    pub fn apply_room_link(&mut self, peer_id: PeerId, link: PeerLink) {
        tracing::info!(%peer_id, ?link, "apply_room_link");
        self.room.set_link(peer_id, link);
    }

    /// Applies one inbound room-message datagram already read off the wire.
    ///
    /// Deliberately split from the actual `recv_from` (see
    /// `room_socket_handle`): that call can block indefinitely (no peer may
    /// ever send anything), and earlier this method did the read itself —
    /// which meant the caller had to hold `Session`'s lock for the entire
    /// wait, starving every other `Session` method (including `send_text`)
    /// until *some* datagram arrived. Splitting it means the lock is only
    /// ever held for this short, synchronous-shaped apply step.
    pub fn apply_room_bytes(&mut self, bytes: &[u8]) -> Result<()> {
        self.room.receive_bytes(bytes)?;
        Ok(())
    }
}

/// See `Session::connect_handles`.
pub struct ConnectHandles {
    pub self_id: PeerId,
    signaling: Arc<LocalSignaling>,
    room_socket: Arc<UdpSocket>,
    audio_socket: Arc<UdpSocket>,
    audio_mesh: Arc<Mutex<AudioMesh>>,
}

/// Establishes connectivity to `peer_id`: the room-message path (which may
/// end up relayed) and, best-effort, the real-time audio path (direct-only
/// — see `audio_mesh`'s docs on why relay isn't offered for live voice). A
/// peer the audio leg fails for still gets text.
///
/// Deliberately a free function, not a `Session` method: it must not hold
/// the session lock for its ~30s-per-attempt duration (see
/// `Session::connect_handles`). Returns the path and the room `PeerLink`
/// the caller should apply via `Session::apply_room_link` — the audio leg
/// applies itself directly, since `audio_mesh` has its own independent
/// lock and was never part of the problem.
pub async fn connect_to_peer(
    handles: &ConnectHandles,
    peer_id: PeerId,
    assumed_rtt: Duration,
    relay_addr: Option<SocketAddr>,
) -> Result<(ConnectionPath, PeerLink)> {
    let room_local_addr = advertisable(handles.room_socket.local_addr()?);
    let established = connection::establish_with_upgrade(
        handles.signaling.as_ref(),
        handles.room_socket.as_ref(),
        EstablishParams {
            self_id: handles.self_id,
            peer_id,
            local_candidate: room_local_addr,
            assumed_rtt,
            nonce: rand::random(),
            relay_addr,
        },
    )
    .await
    .map_err(|e| anyhow::anyhow!("connect to peer failed: {e}"))?;

    let room_link = match established.path {
        ConnectionPath::Direct | ConnectionPath::DirectIpv6 => {
            let addr = established
                .peer_addr
                .context("direct path must carry a peer address")?;
            PeerLink::Direct(addr)
        }
        ConnectionPath::Relayed => {
            let addr = relay_addr.context("relayed path requires a relay address")?;
            PeerLink::Relayed(addr)
        }
    };

    let audio_local_addr = advertisable(handles.audio_socket.local_addr()?);
    if let Ok(audio_established) = connection::establish_direct(
        handles.signaling.as_ref(),
        handles.audio_socket.as_ref(),
        peer_id,
        audio_local_addr,
        assumed_rtt,
        rand::random(),
    )
    .await
    {
        if let Some(addr) = audio_established.peer_addr {
            handles.audio_mesh.lock().await.set_peer(peer_id, addr);
        }
    }

    Ok((established.path, room_link))
}
