//! Invite-by-link: the owner signs a small record naming the room and
//! themselves, and that record round-trips through a URL-safe string. No
//! privacy/crypto layer here (out of MVP scope) — the link just tells a
//! prospective member which room and which owner to contact; anyone who has
//! the link can join, same as a classic invite URL.

use crate::identity::PeerId;
use crate::room::RoomId;
use base64::Engine;
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier};
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use thiserror::Error;

const DOMAIN_TAG: u8 = b'I'; // distinct from log::Entry's signing domain

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Invitation {
    pub room: RoomId,
    pub owner: PeerId,
    /// The owner's signaling server address, so a link is enough to join —
    /// no separate out-of-band exchange of this needed. Included in the
    /// signed bytes so a relay/link-shortener can't redirect a joiner to a
    /// different signaling server without invalidating the signature.
    pub signaling: SocketAddr,
    signature: Signature,
}

#[derive(Debug, Error)]
pub enum InviteError {
    #[error("invitation signature does not verify")]
    BadSignature,
    #[error("CBOR encode failed: {0}")]
    Encode(#[from] ciborium::ser::Error<std::io::Error>),
    #[error("CBOR decode failed: {0}")]
    Decode(#[from] ciborium::de::Error<std::io::Error>),
    #[error("invite link is not valid base64: {0}")]
    Base64(#[from] base64::DecodeError),
}

fn signed_bytes(room: &RoomId, owner: &PeerId, signaling: &SocketAddr) -> Vec<u8> {
    let mut buf = vec![DOMAIN_TAG];
    buf.extend_from_slice(&room.0);
    buf.extend_from_slice(&owner.as_bytes());
    // Variable-length and last, so no length prefix is needed — everything
    // preceding it is fixed-size.
    buf.extend_from_slice(signaling.to_string().as_bytes());
    buf
}

/// Creates an invitation to `room` via `signaling`, signed by `owner_key`.
/// The caller is responsible for making sure `owner_key` actually
/// corresponds to `room.owner` — this function trusts its input,
/// verification happens on the receiving side in [`Invitation::verify`].
pub fn create(owner_key: &SigningKey, room: RoomId, signaling: SocketAddr) -> Invitation {
    let owner = PeerId(owner_key.verifying_key());
    let signature: Signature = owner_key.sign(&signed_bytes(&room, &owner, &signaling));
    Invitation {
        room,
        owner,
        signaling,
        signature,
    }
}

impl Invitation {
    /// Confirms the invitation was actually signed by `self.owner`'s key —
    /// rejects a forged invitation naming a room/owner/signaling triple the
    /// signer doesn't control.
    pub fn verify(&self) -> Result<(), InviteError> {
        let bytes = signed_bytes(&self.room, &self.owner, &self.signaling);
        self.owner
            .0
            .verify(&bytes, &self.signature)
            .map_err(|_| InviteError::BadSignature)
    }

    pub fn encode_link(&self) -> Result<String, InviteError> {
        let mut buf = Vec::new();
        ciborium::ser::into_writer(self, &mut buf)?;
        Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(buf))
    }

    pub fn decode_link(link: &str) -> Result<Self, InviteError> {
        let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(link)?;
        Ok(ciborium::de::from_reader(&bytes[..])?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::rngs::OsRng;

    fn signaling_addr() -> SocketAddr {
        "203.0.113.5:4000".parse().unwrap()
    }

    #[test]
    fn valid_invitation_verifies() {
        let key = SigningKey::generate(&mut OsRng);
        let inv = create(&key, RoomId::random(), signaling_addr());
        assert!(inv.verify().is_ok());
    }

    #[test]
    fn tampered_room_id_fails_verification() {
        let key = SigningKey::generate(&mut OsRng);
        let mut inv = create(&key, RoomId::random(), signaling_addr());
        inv.room = RoomId::random();
        assert!(matches!(inv.verify(), Err(InviteError::BadSignature)));
    }

    #[test]
    fn tampered_signaling_addr_fails_verification() {
        let key = SigningKey::generate(&mut OsRng);
        let mut inv = create(&key, RoomId::random(), signaling_addr());
        inv.signaling = "198.51.100.9:9999".parse().unwrap();
        assert!(matches!(inv.verify(), Err(InviteError::BadSignature)));
    }

    #[test]
    fn forged_owner_fails_verification() {
        let key = SigningKey::generate(&mut OsRng);
        let other_key = SigningKey::generate(&mut OsRng);
        let mut inv = create(&key, RoomId::random(), signaling_addr());
        inv.owner = PeerId(other_key.verifying_key());
        assert!(matches!(inv.verify(), Err(InviteError::BadSignature)));
    }

    #[test]
    fn link_round_trips() {
        let key = SigningKey::generate(&mut OsRng);
        let inv = create(&key, RoomId::random(), signaling_addr());
        let link = inv.encode_link().unwrap();
        let decoded = Invitation::decode_link(&link).unwrap();
        assert_eq!(decoded, inv);
        assert!(decoded.verify().is_ok());
    }

    #[test]
    fn link_is_url_safe() {
        let key = SigningKey::generate(&mut OsRng);
        let inv = create(&key, RoomId::random(), signaling_addr());
        let link = inv.encode_link().unwrap();
        assert!(!link.contains('+'));
        assert!(!link.contains('/'));
        assert!(!link.contains('='));
    }

    #[test]
    fn garbage_link_fails_to_decode() {
        assert!(Invitation::decode_link("not a valid link!!").is_err());
    }
}
