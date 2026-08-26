//! Voluntary asymmetric relay: `Public` peers forward traffic for peers that
//! can't be reached directly. Implements the security invariants from
//! CLAUDE.md — no amplification, no in-room selection, capped/expiring
//! reservations, no relaying over metered links, no relaying by
//! unclassified/private peers.

use crate::reachability::Reachability;
use freevoice_core::PeerId;
use std::collections::BTreeSet;
use std::time::{Duration, Instant};
use thiserror::Error;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum RelayError {
    #[error("relaying this many bytes would exceed what this allocation has received")]
    WouldAmplify,
    #[error("allocation byte cap exceeded")]
    OverByteCap,
    #[error("allocation has expired")]
    Expired,
}

/// Connection metering: relaying is refused on a metered link even if the
/// local user opted in as a relay, since forwarding someone else's traffic
/// on their mobile data plan is not a cost they agreed to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LinkKind {
    Metered,
    Unmetered,
}

pub struct Allocation {
    granted_at: Instant,
    max_bytes: u64,
    max_duration: Duration,
    bytes_received: u64,
    bytes_emitted: u64,
}

impl Allocation {
    pub fn new(now: Instant, max_bytes: u64, max_duration: Duration) -> Self {
        Self {
            granted_at: now,
            max_bytes,
            max_duration,
            bytes_received: 0,
            bytes_emitted: 0,
        }
    }

    pub fn is_expired(&self, now: Instant) -> bool {
        now.duration_since(self.granted_at) >= self.max_duration
    }

    /// Call when a datagram arrives from the allocation holder, before
    /// relaying it onward.
    pub fn record_received(&mut self, bytes: usize) {
        self.bytes_received = self.bytes_received.saturating_add(bytes as u64);
    }

    /// Attempts to relay `bytes` onward. Fails closed: an allocation can
    /// never emit more than it has received up to this call (no
    /// amplification, even transiently) and never more than its total cap.
    pub fn try_emit(&mut self, bytes: usize, now: Instant) -> Result<(), RelayError> {
        if self.is_expired(now) {
            return Err(RelayError::Expired);
        }
        let bytes = bytes as u64;
        if self.bytes_emitted + bytes > self.bytes_received {
            return Err(RelayError::WouldAmplify);
        }
        if self.bytes_emitted + bytes > self.max_bytes {
            return Err(RelayError::OverByteCap);
        }
        self.bytes_emitted += bytes;
        Ok(())
    }
}

/// Whether `candidate` may currently act as a relay at all, independent of
/// any specific allocation.
pub fn may_act_as_relay(reachability: Reachability, link: LinkKind) -> bool {
    reachability == Reachability::Public && link == LinkKind::Unmetered
}

/// Picks a relay uniformly at random from `public_peers`, excluding anyone
/// in `room_participants` — a relay must never be chosen from inside the
/// room being relayed for, so no one in the room can correlate "who relayed
/// for me" with another member's IP.
pub fn select_relay<R: rand::Rng>(
    public_peers: &[PeerId],
    room_participants: &BTreeSet<PeerId>,
    rng: &mut R,
) -> Option<PeerId> {
    let eligible: Vec<&PeerId> = public_peers
        .iter()
        .filter(|p| !room_participants.contains(p))
        .collect();
    if eligible.is_empty() {
        return None;
    }
    eligible.get(rng.gen_range(0..eligible.len())).map(|p| **p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::SigningKey;
    use rand::rngs::OsRng;
    use rand::SeedableRng;

    fn peer() -> PeerId {
        PeerId(SigningKey::generate(&mut OsRng).verifying_key())
    }

    #[test]
    fn cannot_emit_more_than_received() {
        let now = Instant::now();
        let mut alloc = Allocation::new(now, 1_000_000, Duration::from_secs(60));
        alloc.record_received(100);
        assert_eq!(alloc.try_emit(100, now), Ok(()));
        assert_eq!(alloc.try_emit(1, now), Err(RelayError::WouldAmplify));
    }

    #[test]
    fn cannot_exceed_byte_cap_even_if_received_covers_it() {
        let now = Instant::now();
        let mut alloc = Allocation::new(now, 50, Duration::from_secs(60));
        alloc.record_received(1000);
        assert_eq!(alloc.try_emit(50, now), Ok(()));
        assert_eq!(alloc.try_emit(1, now), Err(RelayError::OverByteCap));
    }

    #[test]
    fn expires_after_max_duration() {
        let now = Instant::now();
        let mut alloc = Allocation::new(now, 1_000_000, Duration::from_secs(60));
        alloc.record_received(100);
        let later = now + Duration::from_secs(61);
        assert_eq!(alloc.try_emit(1, later), Err(RelayError::Expired));
    }

    #[test]
    fn only_public_unmetered_may_relay() {
        assert!(may_act_as_relay(Reachability::Public, LinkKind::Unmetered));
        assert!(!may_act_as_relay(Reachability::Public, LinkKind::Metered));
        assert!(!may_act_as_relay(
            Reachability::Private,
            LinkKind::Unmetered
        ));
        assert!(!may_act_as_relay(
            Reachability::Unknown,
            LinkKind::Unmetered
        ));
    }

    #[test]
    fn relay_never_selected_from_room_participants() {
        let in_room = peer();
        let outside = peer();
        let mut room = BTreeSet::new();
        room.insert(in_room);
        let candidates = vec![in_room, outside];
        let mut rng = rand::rngs::StdRng::seed_from_u64(42);
        for _ in 0..50 {
            let chosen = select_relay(&candidates, &room, &mut rng);
            assert_eq!(chosen, Some(outside));
        }
    }

    #[test]
    fn no_eligible_relay_returns_none() {
        let only = peer();
        let mut room = BTreeSet::new();
        room.insert(only);
        let mut rng = rand::rngs::StdRng::seed_from_u64(1);
        assert_eq!(select_relay(&[only], &room, &mut rng), None);
        assert_eq!(select_relay(&[], &room, &mut rng), None);
    }
}
