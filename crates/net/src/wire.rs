//! Wire messages exchanged over the signaling channel (see `freevoice-signal`)
//! to set up a connection: reflexive-address observations, dial-back probes,
//! hole-punch coordination, and relay allocation.

use crate::reachability::ProbeOutcome;
use freevoice_core::PeerId;
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::time::Duration;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum SignalMessage {
    /// "I received a datagram from you at this address" — the Identify
    /// exchange (see `identify.rs`).
    ObservedAddress {
        address: SocketAddr,
    },

    /// "Please dial me back at this address and tell me if it worked" — used
    /// to classify reachability without an external STUN server.
    DialBackRequest {
        address: SocketAddr,
    },
    DialBackResult {
        outcome: DialBackOutcome,
    },

    /// Coordinates a synchronized hole-punch attempt: candidate addresses
    /// plus the measured RTT to the signaling peer, which both sides use to
    /// derive when to start dialing (see `holepunch::dial_delay`).
    HolePunchOffer {
        candidates: Vec<SocketAddr>,
        measured_rtt: Duration,
        nonce: u64,
    },

    /// Requests a relay allocation from a `Public` peer selected outside the
    /// room (see `relay::select_relay`).
    RelayAllocateRequest,
    RelayAllocateGrant {
        relay_addr: SocketAddr,
        max_bytes: u64,
        max_duration: Duration,
    },
    RelayAllocateDenied {
        reason: String,
    },

    /// RTT measurement over the signaling channel itself (see
    /// `connection::measure_rtt`): the receiver must echo `Pong` immediately
    /// on receipt, so the round trip approximates the signaling channel's
    /// latency to that peer.
    Ping {
        nonce: u64,
    },
    Pong {
        nonce: u64,
    },
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub enum DialBackOutcome {
    Reached,
    Unreachable,
}

impl From<DialBackOutcome> for ProbeOutcome {
    fn from(o: DialBackOutcome) -> Self {
        match o {
            DialBackOutcome::Reached => ProbeOutcome::Reached,
            DialBackOutcome::Unreachable => ProbeOutcome::Unreachable,
        }
    }
}

/// A candidate to dial, tagged with a coarse priority: `Direct`/`DirectIpv6`
/// are always attempted before falling back to a relay. IPv6 candidates are
/// never filtered out — see `CLAUDE.md`'s M1 acceptance criteria — so both
/// address families are always offered.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Candidate {
    pub addr: SocketAddr,
}

impl Candidate {
    pub fn is_ipv6(&self) -> bool {
        self.addr.is_ipv6()
    }
}

/// Who to prefer when multiple candidates are viable: same-address-family
/// direct connections beat everything, then IPv6 direct still beats IPv4
/// direct is NOT assumed — both are "direct" and either resolving first wins.
/// Relay is always last resort.
pub fn rank_candidates(mut candidates: Vec<Candidate>) -> Vec<Candidate> {
    candidates.sort_by_key(|c| !c.is_ipv6()); // IPv6 first, arbitrary tie-break otherwise
    candidates
}

#[derive(Debug, Serialize, Deserialize)]
pub struct RelayEnvelope {
    pub allocation_holder: PeerId,
    pub payload: Vec<u8>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ipv6_candidates_are_never_dropped_by_ranking() {
        let v4: SocketAddr = "1.2.3.4:1000".parse().unwrap();
        let v6: SocketAddr = "[::1]:1000".parse().unwrap();
        let ranked = rank_candidates(vec![Candidate { addr: v4 }, Candidate { addr: v6 }]);
        assert_eq!(ranked.len(), 2);
        assert!(ranked.iter().any(|c| c.addr == v4));
        assert!(ranked.iter().any(|c| c.addr == v6));
        assert!(ranked[0].is_ipv6());
    }
}
