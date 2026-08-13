//! Ties `log::Log` (generic signed append-only bytes) to `room::Room`
//! (membership) and `message::MessageBody` (what the bytes mean): an entry
//! is only accepted if it decodes to a message for *this* room, and if its
//! signed author is actually allowed to say that kind of thing right now.
//!
//! Membership changes are driven by the messages themselves — `Join` adds
//! the signer, `Leave` removes them — so membership state can always be
//! reconstructed by replaying the log, no side-channel needed.

use crate::log::{Entry, Log, LogError};
use crate::message::{self, MessageContent, MessageError};
use crate::room::{self, Room};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum RoomLogError {
    #[error("message body isn't for this room")]
    WrongRoom,
    #[error("message content couldn't be decoded: {0}")]
    Message(#[from] MessageError),
    #[error("log rejected the entry: {0}")]
    Log(#[from] LogError),
    #[error("sender is not a member of this room")]
    NotAMember,
    #[error("room is full")]
    RoomFull,
}

pub struct RoomLog {
    room: Room,
    log: Log,
}

impl RoomLog {
    pub fn new(room: Room) -> Self {
        Self {
            room,
            log: Log::new(),
        }
    }

    pub fn room(&self) -> &Room {
        &self.room
    }

    pub fn entries(&self) -> &[Entry] {
        self.log.entries()
    }

    /// The sequence number `author`'s next entry must have to be accepted.
    /// Callers buffering out-of-order network arrivals (see
    /// `crate::reorder_buffer::ReorderBuffer`) use this to know when a
    /// buffered entry has become appendable.
    pub fn next_seq_for(&self, author: &crate::identity::PeerId) -> u64 {
        self.log.next_seq_for(author)
    }

    /// Validates the entry against current room state (right room, sender
    /// allowed to say this), then appends it — which independently
    /// verifies the signature and sequence number (see `log::Log::append`).
    /// Only on success does membership actually change, so a rejected
    /// entry never has a partial effect.
    pub fn append(&mut self, entry: Entry) -> Result<(), RoomLogError> {
        let body = message::decode_body(&entry.body)?;
        if body.room != self.room.id {
            return Err(RoomLogError::WrongRoom);
        }

        match &body.content {
            MessageContent::Text(_) | MessageContent::Leave => {
                if !self.room.contains(&entry.author) {
                    return Err(RoomLogError::NotAMember);
                }
            }
            MessageContent::Join => {
                if !self.room.contains(&entry.author) && self.room.len() >= room::MAX_MEMBERS {
                    return Err(RoomLogError::RoomFull);
                }
            }
        }

        self.log.append(entry.clone())?;

        match body.content {
            MessageContent::Join => {
                // Capacity was already checked above; this cannot fail.
                let _ = self.room.add_member(entry.author);
            }
            MessageContent::Leave => {
                self.room.remove_member(&entry.author);
            }
            MessageContent::Text(_) => {}
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::PeerId;
    use crate::log::sign_entry;
    use crate::message::MessageBody;
    use ed25519_dalek::SigningKey;
    use rand::rngs::OsRng;

    fn keypair() -> (SigningKey, PeerId) {
        let sk = SigningKey::generate(&mut OsRng);
        let id = PeerId(sk.verifying_key());
        (sk, id)
    }

    fn signed(
        key: &SigningKey,
        seq: u64,
        room: crate::room::RoomId,
        content: MessageContent,
    ) -> Entry {
        let body = MessageBody { room, content };
        let bytes = message::encode_body(&body).unwrap();
        sign_entry(key, seq, bytes).unwrap()
    }

    #[test]
    fn owner_can_post_text_from_the_start() {
        let (owner_key, owner_id) = keypair();
        let room = Room::new(owner_id);
        let room_id = room.id;
        let mut log = RoomLog::new(room);

        let entry = signed(&owner_key, 0, room_id, MessageContent::Text("oi".into()));
        assert!(log.append(entry).is_ok());
        assert_eq!(log.entries().len(), 1);
    }

    #[test]
    fn non_member_cannot_post_text() {
        let (owner_key, owner_id) = keypair();
        let (outsider_key, _) = keypair();
        let room = Room::new(owner_id);
        let room_id = room.id;
        let mut log = RoomLog::new(room);
        let _ = owner_key; // owner unused beyond room creation here

        let entry = signed(
            &outsider_key,
            0,
            room_id,
            MessageContent::Text("intruso".into()),
        );
        assert!(matches!(log.append(entry), Err(RoomLogError::NotAMember)));
        assert_eq!(log.entries().len(), 0);
    }

    #[test]
    fn join_then_text_succeeds() {
        let (owner_key, owner_id) = keypair();
        let (member_key, member_id) = keypair();
        let room = Room::new(owner_id);
        let room_id = room.id;
        let mut log = RoomLog::new(room);
        let _ = owner_key;

        let join = signed(&member_key, 0, room_id, MessageContent::Join);
        log.append(join).unwrap();
        assert!(log.room().contains(&member_id));

        let text = signed(&member_key, 1, room_id, MessageContent::Text("oi".into()));
        assert!(log.append(text).is_ok());
    }

    #[test]
    fn join_past_capacity_is_rejected_and_log_unaffected() {
        let (owner_key, owner_id) = keypair();
        let room = Room::new(owner_id);
        let room_id = room.id;
        let mut log = RoomLog::new(room);
        let _ = owner_key;

        // Fill up to MAX_MEMBERS (owner already counts as one).
        for i in 1..room::MAX_MEMBERS {
            let (key, _) = keypair();
            let join = signed(&key, 0, room_id, MessageContent::Join);
            log.append(join).unwrap();
            let _ = i;
        }
        assert_eq!(log.room().len(), room::MAX_MEMBERS);
        let before = log.entries().len();

        let (extra_key, _) = keypair();
        let overflow_join = signed(&extra_key, 0, room_id, MessageContent::Join);
        assert!(matches!(
            log.append(overflow_join),
            Err(RoomLogError::RoomFull)
        ));
        assert_eq!(log.entries().len(), before);
    }

    #[test]
    fn leave_then_text_is_rejected() {
        let (owner_key, owner_id) = keypair();
        let (member_key, member_id) = keypair();
        let room = Room::new(owner_id);
        let room_id = room.id;
        let mut log = RoomLog::new(room);
        let _ = owner_key;

        log.append(signed(&member_key, 0, room_id, MessageContent::Join))
            .unwrap();
        log.append(signed(&member_key, 1, room_id, MessageContent::Leave))
            .unwrap();
        assert!(!log.room().contains(&member_id));

        let after_leave = signed(&member_key, 2, room_id, MessageContent::Text("?".into()));
        assert!(matches!(
            log.append(after_leave),
            Err(RoomLogError::NotAMember)
        ));
    }

    #[test]
    fn message_for_a_different_room_is_rejected() {
        let (owner_key, owner_id) = keypair();
        let room = Room::new(owner_id);
        let mut log = RoomLog::new(room);

        let other_room = crate::room::RoomId::random();
        let entry = signed(&owner_key, 0, other_room, MessageContent::Text("oi".into()));
        assert!(matches!(log.append(entry), Err(RoomLogError::WrongRoom)));
    }

    #[test]
    fn tampered_signature_is_rejected_by_the_underlying_log() {
        let (owner_key, owner_id) = keypair();
        let room = Room::new(owner_id);
        let room_id = room.id;
        let mut log = RoomLog::new(room);

        let mut entry = signed(&owner_key, 0, room_id, MessageContent::Text("oi".into()));
        // Re-encode a different body under the same (now-mismatched) signature.
        let tampered = MessageBody {
            room: room_id,
            content: MessageContent::Text("adulterado".into()),
        };
        entry.body = message::encode_body(&tampered).unwrap();
        assert!(matches!(
            log.append(entry),
            Err(RoomLogError::Log(LogError::BadSignature))
        ));
    }
}
