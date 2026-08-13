//! What goes inside a [`crate::log::Entry`] body for a room: the log itself
//! is content-agnostic (raw signed bytes), this defines the room-specific
//! meaning of those bytes.

use crate::room::RoomId;
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum MessageContent {
    Text(String),
    Join,
    Leave,
}

/// A message body is scoped to one room, so a peer that's a member of
/// several rooms can't have an entry from one room replayed into another.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct MessageBody {
    pub room: RoomId,
    pub content: MessageContent,
}

#[derive(Debug, Error)]
pub enum MessageError {
    #[error("CBOR encode failed: {0}")]
    Encode(#[from] ciborium::ser::Error<std::io::Error>),
    #[error("CBOR decode failed: {0}")]
    Decode(#[from] ciborium::de::Error<std::io::Error>),
}

pub fn encode_body(body: &MessageBody) -> Result<Vec<u8>, MessageError> {
    let mut buf = Vec::new();
    ciborium::ser::into_writer(body, &mut buf)?;
    Ok(buf)
}

pub fn decode_body(bytes: &[u8]) -> Result<MessageBody, MessageError> {
    Ok(ciborium::de::from_reader(bytes)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::room::RoomId;

    #[test]
    fn round_trips_through_cbor() {
        let body = MessageBody {
            room: RoomId::random(),
            content: MessageContent::Text("oi".to_string()),
        };
        let bytes = encode_body(&body).unwrap();
        let decoded = decode_body(&bytes).unwrap();
        assert_eq!(decoded, body);
    }

    #[test]
    fn join_and_leave_round_trip_too() {
        for content in [MessageContent::Join, MessageContent::Leave] {
            let body = MessageBody {
                room: RoomId::random(),
                content: content.clone(),
            };
            let bytes = encode_body(&body).unwrap();
            assert_eq!(decode_body(&bytes).unwrap().content, content);
        }
    }

    #[test]
    fn empty_bytes_fail_to_decode() {
        assert!(decode_body(&[]).is_err());
    }
}
