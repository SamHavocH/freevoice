//! Real UDP I/O: framed messages over a `tokio::net::UdpSocket`, and the
//! actual simultaneous-open dial used by hole punching.

use crate::holepunch::{PUNCH_BURST_COUNT, PUNCH_BURST_SPACING};
use serde::{de::DeserializeOwned, Serialize};
use std::io;
use std::net::SocketAddr;
use std::time::Duration;
use thiserror::Error;
use tokio::net::UdpSocket;
use tokio::time::timeout;

#[derive(Debug, Error)]
pub enum TransportError {
    #[error("socket I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("CBOR encode failed: {0}")]
    Encode(#[from] ciborium::ser::Error<io::Error>),
    #[error("CBOR decode failed: {0}")]
    Decode(#[from] ciborium::de::Error<io::Error>),
    #[error("no punch reply arrived before the deadline")]
    PunchTimedOut,
}

const MAX_DATAGRAM: usize = 1200;

/// Minimal async datagram interface. Exists so [`hole_punch`] can run, in
/// tests, against a simulated NAT instead of a bare `tokio::net::UdpSocket` —
/// the simulated cone/symmetric behavior lives entirely behind this trait,
/// so the function under test is the exact one used in production.
pub trait Datagram {
    fn send_to(
        &self,
        buf: &[u8],
        addr: SocketAddr,
    ) -> impl std::future::Future<Output = io::Result<usize>> + Send;

    fn recv_from(
        &self,
        buf: &mut [u8],
    ) -> impl std::future::Future<Output = io::Result<(usize, SocketAddr)>> + Send;
}

impl Datagram for UdpSocket {
    async fn send_to(&self, buf: &[u8], addr: SocketAddr) -> io::Result<usize> {
        UdpSocket::send_to(self, buf, addr).await
    }

    async fn recv_from(&self, buf: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        UdpSocket::recv_from(self, buf).await
    }
}

pub async fn send_message<T: Serialize>(
    socket: &UdpSocket,
    to: SocketAddr,
    msg: &T,
) -> Result<(), TransportError> {
    let mut buf = Vec::new();
    ciborium::ser::into_writer(msg, &mut buf)?;
    socket.send_to(&buf, to).await?;
    Ok(())
}

pub async fn recv_message<T: DeserializeOwned>(
    socket: &UdpSocket,
) -> Result<(T, SocketAddr), TransportError> {
    let mut buf = vec![0u8; MAX_DATAGRAM];
    let (n, from) = socket.recv_from(&mut buf).await?;
    let msg = ciborium::de::from_reader(&buf[..n])?;
    Ok((msg, from))
}

/// A minimal marker datagram used purely to open/verify a NAT mapping; carries
/// no application data.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct Punch {
    pub nonce: u64,
}

/// Sends a short burst of punch datagrams to `peer_addr` and waits for any
/// inbound datagram from that same address, which proves both directions of
/// the path are now open. Returns once a reply is observed, or times out.
///
/// Callers are expected to have already delayed by [`crate::holepunch::dial_delay`]
/// so both sides start their bursts at roughly the same time.
pub async fn hole_punch<S: Datagram + Sync>(
    socket: &S,
    peer_addr: SocketAddr,
    nonce: u64,
    overall_timeout: Duration,
) -> Result<(), TransportError> {
    let punch = Punch { nonce };
    let mut buf = Vec::new();
    ciborium::ser::into_writer(&punch, &mut buf)?;

    // Never resolves on its own once the burst is sent, so the race below
    // always resolves via `wait_for_reply` (or the outer timeout).
    let send_burst = async {
        for i in 0..PUNCH_BURST_COUNT {
            let _ = socket.send_to(&buf, peer_addr).await;
            if i + 1 < PUNCH_BURST_COUNT {
                tokio::time::sleep(PUNCH_BURST_SPACING).await;
            }
        }
        std::future::pending::<()>().await
    };

    let wait_for_reply = async {
        let mut rbuf = vec![0u8; MAX_DATAGRAM];
        loop {
            let (n, from) = socket
                .recv_from(&mut rbuf)
                .await
                .map_err(TransportError::Io)?;
            // Strict address+port match: this is what tells apart a cone NAT
            // (the peer's reply arrives from exactly the mapped endpoint we
            // were told about) from a symmetric NAT (the peer's NAT opens a
            // *different* mapping for the reply, so the port never matches
            // and this punch correctly fails, falling back to relay).
            if from == peer_addr {
                let _: Punch = ciborium::de::from_reader(&rbuf[..n])?;
                return Ok::<(), TransportError>(());
            }
        }
    };

    timeout(overall_timeout, async {
        tokio::pin!(send_burst);
        tokio::pin!(wait_for_reply);
        tokio::select! {
            result = &mut wait_for_reply => result,
            _ = &mut send_burst => unreachable!("send_burst never resolves"),
        }
    })
    .await
    .map_err(|_| TransportError::PunchTimedOut)?
}
