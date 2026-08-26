//! `LocalSignaling`: a WebSocket-based signaling channel for development
//! only. Peers connect to a shared local hub, register their `PeerId`, and
//! the hub relays messages by target `PeerId`. **Never use in production —
//! there is no authentication, and the hub is a single point of
//! trust/failure.** `FreenetSignaling` (M4) replaces this.

#![cfg(feature = "dev-signaling")]

use crate::signaling::{SignalError, Signaling};
use async_trait::async_trait;
use freevoice_core::PeerId;
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, Mutex};
use tokio_tungstenite::tungstenite::Message as WsMessage;

#[derive(Serialize, Deserialize)]
enum ClientMessage {
    Hello { peer_id: PeerId },
    Send { to: PeerId, payload: Vec<u8> },
}

#[derive(Serialize, Deserialize)]
struct ServerMessage {
    from: PeerId,
    payload: Vec<u8>,
}

type Registry = Arc<Mutex<HashMap<PeerId, mpsc::UnboundedSender<Vec<u8>>>>>;

/// The dev-only relay hub. Bind it once per test/dev session; every
/// `LocalSignaling` client connects to its address.
pub struct LocalSignalingServer {
    pub local_addr: SocketAddr,
}

impl LocalSignalingServer {
    pub async fn bind(addr: &str) -> std::io::Result<Self> {
        let listener = TcpListener::bind(addr).await?;
        let local_addr = listener.local_addr()?;
        let registry: Registry = Arc::new(Mutex::new(HashMap::new()));

        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    return;
                };
                tokio::spawn(handle_connection(stream, registry.clone()));
            }
        });

        Ok(Self { local_addr })
    }
}

async fn handle_connection(stream: TcpStream, registry: Registry) {
    let Ok(ws) = tokio_tungstenite::accept_async(stream).await else {
        return;
    };
    let (mut write, mut read) = ws.split();

    let Some(Ok(WsMessage::Binary(hello_bytes))) = read.next().await else {
        return;
    };
    let Ok(ClientMessage::Hello { peer_id }) = ciborium::de::from_reader(&hello_bytes[..]) else {
        return;
    };

    let (tx, mut rx) = mpsc::unbounded_channel::<Vec<u8>>();
    registry.lock().await.insert(peer_id, tx);

    let outbound = tokio::spawn(async move {
        while let Some(bytes) = rx.recv().await {
            if write.send(WsMessage::Binary(bytes)).await.is_err() {
                break;
            }
        }
    });

    while let Some(Ok(msg)) = read.next().await {
        let WsMessage::Binary(bytes) = msg else {
            continue;
        };
        let Ok(ClientMessage::Send { to, payload }) = ciborium::de::from_reader(&bytes[..]) else {
            continue;
        };
        let mut buf = Vec::new();
        if ciborium::ser::into_writer(
            &ServerMessage {
                from: peer_id,
                payload,
            },
            &mut buf,
        )
        .is_err()
        {
            continue;
        }
        if let Some(target) = registry.lock().await.get(&to) {
            let _ = target.send(buf);
        }
    }

    registry.lock().await.remove(&peer_id);
    outbound.abort();
}

pub struct LocalSignaling {
    write: Mutex<
        futures_util::stream::SplitSink<
            tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>,
            WsMessage,
        >,
    >,
    inbound: Mutex<mpsc::UnboundedReceiver<(PeerId, Vec<u8>)>>,
}

impl LocalSignaling {
    // Cold path, once per signaling session. See the size note on
    // `SignalError` for why the variant is not boxed.
    #[allow(clippy::result_large_err)]
    pub async fn connect(server_addr: SocketAddr, self_id: PeerId) -> Result<Self, SignalError> {
        let url = format!("ws://{server_addr}");
        let (ws, _) = tokio_tungstenite::connect_async(url)
            .await
            .map_err(|e| SignalError::Io(e.to_string()))?;
        let (mut write, mut read) = ws.split();

        let mut hello_buf = Vec::new();
        ciborium::ser::into_writer(&ClientMessage::Hello { peer_id: self_id }, &mut hello_buf)
            .map_err(|e| SignalError::Io(e.to_string()))?;
        write
            .send(WsMessage::Binary(hello_buf))
            .await
            .map_err(|e| SignalError::Io(e.to_string()))?;

        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(Ok(msg)) = read.next().await {
                let WsMessage::Binary(bytes) = msg else {
                    continue;
                };
                let Ok(ServerMessage { from, payload }) = ciborium::de::from_reader(&bytes[..])
                else {
                    continue;
                };
                if tx.send((from, payload)).is_err() {
                    return;
                }
            }
        });

        Ok(Self {
            write: Mutex::new(write),
            inbound: Mutex::new(rx),
        })
    }
}

#[async_trait]
impl Signaling for LocalSignaling {
    async fn send(&self, to: PeerId, payload: Vec<u8>) -> Result<(), SignalError> {
        let mut buf = Vec::new();
        ciborium::ser::into_writer(&ClientMessage::Send { to, payload }, &mut buf)
            .map_err(|e| SignalError::Io(e.to_string()))?;
        self.write
            .lock()
            .await
            .send(WsMessage::Binary(buf))
            .await
            .map_err(|e| SignalError::Io(e.to_string()))
    }

    async fn recv(&self) -> Result<(PeerId, Vec<u8>), SignalError> {
        self.inbound
            .lock()
            .await
            .recv()
            .await
            .ok_or(SignalError::Closed)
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
    async fn two_clients_exchange_a_message_through_the_hub() {
        let server = LocalSignalingServer::bind("127.0.0.1:0").await.unwrap();
        let alice_id = peer();
        let bob_id = peer();

        let alice = LocalSignaling::connect(server.local_addr, alice_id)
            .await
            .unwrap();
        let bob = LocalSignaling::connect(server.local_addr, bob_id)
            .await
            .unwrap();

        // Give the hub a moment to register both connections before we rely
        // on routing between them.
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;

        alice.send(bob_id, b"hello bob".to_vec()).await.unwrap();
        let (from, payload) = bob.recv().await.unwrap();
        assert_eq!(from, alice_id);
        assert_eq!(payload, b"hello bob");
    }
}
