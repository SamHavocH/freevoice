//! Room membership. Deliberately minimal per the MVP scope: no privacy,
//! no encryption, no moderation/ban, no invite tree — just "who's in the
//! room," capped at the mesh-audio group size.

use crate::identity::PeerId;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use thiserror::Error;

/// Random per-room identifier, generated once at creation — not derived
/// from anything, so it carries no information about the owner.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
pub struct RoomId(pub [u8; 32]);

impl RoomId {
    pub fn random() -> Self {
        use rand::RngCore;
        let mut bytes = [0u8; 32];
        rand::rngs::OsRng.fill_bytes(&mut bytes);
        Self(bytes)
    }
}

impl std::fmt::Display for RoomId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for byte in self.0 {
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

/// The MVP's mesh audio caps out at 8 participants (CLAUDE.md's MVP
/// scope) — enforced here so nothing upstream can silently grow past what
/// the mesh can actually carry.
pub const MAX_MEMBERS: usize = 8;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum RoomError {
    #[error("room already has the maximum of {MAX_MEMBERS} members")]
    Full,
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Room {
    pub id: RoomId,
    pub owner: PeerId,
    members: BTreeSet<PeerId>,
}

impl Room {
    pub fn new(owner: PeerId) -> Self {
        let mut members = BTreeSet::new();
        members.insert(owner);
        Self {
            id: RoomId::random(),
            owner,
            members,
        }
    }

    /// Seeds local state for a room this peer is *joining* (its id/owner
    /// learned from an [`crate::invite::Invitation`]) — starts knowing only
    /// the owner as a member, a conservative baseline. Replaying the room's
    /// log of `Join`/`Leave` entries (see [`crate::room_log::RoomLog`])
    /// fills in the rest.
    pub fn joining(id: RoomId, owner: PeerId) -> Self {
        let mut members = BTreeSet::new();
        members.insert(owner);
        Self { id, owner, members }
    }

    pub fn members(&self) -> &BTreeSet<PeerId> {
        &self.members
    }

    pub fn len(&self) -> usize {
        self.members.len()
    }

    pub fn is_empty(&self) -> bool {
        self.members.is_empty()
    }

    pub fn contains(&self, member: &PeerId) -> bool {
        self.members.contains(member)
    }

    /// Adds `member`. A member already present is a no-op success (joining
    /// twice isn't an error), but growing past [`MAX_MEMBERS`] is rejected.
    pub fn add_member(&mut self, member: PeerId) -> Result<(), RoomError> {
        if self.members.contains(&member) {
            return Ok(());
        }
        if self.members.len() >= MAX_MEMBERS {
            return Err(RoomError::Full);
        }
        self.members.insert(member);
        Ok(())
    }

    /// Removes `member`. Removing the owner is allowed at this layer —
    /// whether that's meaningful (e.g. "room orphaned") is a decision for
    /// whoever calls this, not this type.
    pub fn remove_member(&mut self, member: &PeerId) {
        self.members.remove(member);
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
    fn new_room_contains_only_the_owner() {
        let owner = peer();
        let room = Room::new(owner);
        assert_eq!(room.len(), 1);
        assert!(room.contains(&owner));
    }

    #[test]
    fn adding_the_same_member_twice_is_a_no_op() {
        let mut room = Room::new(peer());
        let member = peer();
        room.add_member(member).unwrap();
        room.add_member(member).unwrap();
        assert_eq!(room.len(), 2);
    }

    #[test]
    fn cannot_exceed_max_members() {
        let mut room = Room::new(peer());
        for _ in 1..MAX_MEMBERS {
            room.add_member(peer()).unwrap();
        }
        assert_eq!(room.len(), MAX_MEMBERS);
        assert_eq!(room.add_member(peer()), Err(RoomError::Full));
    }

    #[test]
    fn remove_member_drops_them() {
        let owner = peer();
        let member = peer();
        let mut room = Room::new(owner);
        room.add_member(member).unwrap();
        room.remove_member(&member);
        assert!(!room.contains(&member));
    }

    #[test]
    fn two_rooms_never_share_an_id() {
        let a = Room::new(peer());
        let b = Room::new(peer());
        assert_ne!(a.id, b.id);
    }

    #[test]
    fn joining_starts_with_only_the_owner_known() {
        let owner = peer();
        let id = RoomId::random();
        let room = Room::joining(id, owner);
        assert_eq!(room.id, id);
        assert_eq!(room.len(), 1);
        assert!(room.contains(&owner));
    }
}
