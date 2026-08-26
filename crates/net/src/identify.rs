//! Reflexive address discovery by peer-to-peer exchange (libp2p Identify style).
//! No external STUN server: each peer tells the other what address it was
//! observed from, over whatever signaling/relay channel is already open.

use freevoice_core::PeerId;
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;

/// Sent to a peer after receiving a datagram from them: "this is the address
/// I saw you at."
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObservedAddress {
    pub observed_by: PeerId,
    pub address: SocketAddr,
}

/// Accumulates observations from multiple peers about our own external
/// address. Agreement across independent observers is what lets us trust an
/// address as our real reflexive address, since a single observer could be
/// lying or itself behind an inconsistent NAT.
#[derive(Default, Debug)]
pub struct SelfAddressBook {
    observations: Vec<ObservedAddress>,
}

impl SelfAddressBook {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record(&mut self, observation: ObservedAddress) {
        self.observations.push(observation);
    }

    /// The address is trusted once at least `quorum` distinct peers agree on
    /// the same `SocketAddr`. Returns `None` below quorum.
    pub fn best_guess(&self, quorum: usize) -> Option<SocketAddr> {
        let mut by_addr: std::collections::BTreeMap<
            SocketAddr,
            std::collections::BTreeSet<PeerId>,
        > = std::collections::BTreeMap::new();
        for obs in &self.observations {
            by_addr
                .entry(obs.address)
                .or_default()
                .insert(obs.observed_by);
        }
        by_addr
            .into_iter()
            .find(|(_, observers)| observers.len() >= quorum)
            .map(|(addr, _)| addr)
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

    #[test]
    fn no_guess_below_quorum() {
        let mut book = SelfAddressBook::new();
        book.record(ObservedAddress {
            observed_by: peer(),
            address: "1.2.3.4:5000".parse().unwrap(),
        });
        assert_eq!(book.best_guess(2), None);
    }

    #[test]
    fn guess_once_quorum_agrees() {
        let mut book = SelfAddressBook::new();
        let addr: SocketAddr = "1.2.3.4:5000".parse().unwrap();
        book.record(ObservedAddress {
            observed_by: peer(),
            address: addr,
        });
        book.record(ObservedAddress {
            observed_by: peer(),
            address: addr,
        });
        assert_eq!(book.best_guess(2), Some(addr));
    }

    #[test]
    fn disagreeing_observers_never_reach_quorum() {
        let mut book = SelfAddressBook::new();
        book.record(ObservedAddress {
            observed_by: peer(),
            address: "1.2.3.4:5000".parse().unwrap(),
        });
        book.record(ObservedAddress {
            observed_by: peer(),
            address: "1.2.3.4:5001".parse().unwrap(),
        });
        assert_eq!(book.best_guess(2), None);
    }
}
