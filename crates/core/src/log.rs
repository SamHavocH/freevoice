//! Append-only, Ed25519-signed message log. Pure in-memory structure; persistence is `app`'s job.

use crate::identity::PeerId;
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier};
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq, Debug)]
pub struct Entry {
    pub author: PeerId,
    pub seq: u64,
    pub body: Vec<u8>,
    pub signature: Signature,
}

#[derive(Debug, Error)]
pub enum LogError {
    #[error("entry signature does not verify")]
    BadSignature,
    #[error("entry seq {got} is not the expected next seq {expected}")]
    OutOfOrder { expected: u64, got: u64 },
    #[error("CBOR encode failed: {0}")]
    Encode(#[from] ciborium::ser::Error<std::io::Error>),
}

fn signed_bytes(author: &PeerId, seq: u64, body: &[u8]) -> Result<Vec<u8>, LogError> {
    let mut buf = Vec::new();
    ciborium::ser::into_writer(&(author.as_bytes(), seq, body), &mut buf)?;
    Ok(buf)
}

pub fn sign_entry(key: &SigningKey, seq: u64, body: Vec<u8>) -> Result<Entry, LogError> {
    let author = PeerId(key.verifying_key());
    let bytes = signed_bytes(&author, seq, &body)?;
    let signature: Signature = key.sign(&bytes);
    Ok(Entry {
        author,
        seq,
        body,
        signature,
    })
}

#[derive(Default)]
pub struct Log {
    entries: Vec<Entry>,
}

/// Verifies `entry`'s signature independent of any particular `Log`'s
/// state — used both by `Log::append` and by anything (like
/// `ReorderBuffer`) that needs to reject a forged entry before it's even
/// eligible to be buffered.
pub fn verify_signature(entry: &Entry) -> Result<(), LogError> {
    let bytes = signed_bytes(&entry.author, entry.seq, &entry.body)?;
    entry
        .author
        .0
        .verify(&bytes, &entry.signature)
        .map_err(|_| LogError::BadSignature)
}

impl Log {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// The sequence number `author`'s next entry must have to be accepted.
    pub fn next_seq_for(&self, author: &PeerId) -> u64 {
        self.entries
            .iter()
            .rev()
            .find(|e| e.author == *author)
            .map(|e| e.seq + 1)
            .unwrap_or(0)
    }

    /// Verifies the entry's signature and appends it. Rejects anything that
    /// isn't the author's next sequence number, since the log is append-only
    /// per author and gaps would break replay.
    pub fn append(&mut self, entry: Entry) -> Result<(), LogError> {
        verify_signature(&entry)?;

        let expected = self.next_seq_for(&entry.author);
        if entry.seq != expected {
            return Err(LogError::OutOfOrder {
                expected,
                got: entry.seq,
            });
        }

        self.entries.push(entry);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::rngs::OsRng;

    #[test]
    fn append_accepts_valid_signed_entry() {
        let key = SigningKey::generate(&mut OsRng);
        let entry = sign_entry(&key, 0, b"hello".to_vec()).unwrap();
        let mut log = Log::new();
        log.append(entry).unwrap();
        assert_eq!(log.entries().len(), 1);
    }

    #[test]
    fn append_rejects_tampered_body() {
        let key = SigningKey::generate(&mut OsRng);
        let mut entry = sign_entry(&key, 0, b"hello".to_vec()).unwrap();
        entry.body = b"tampered".to_vec();
        let mut log = Log::new();
        assert!(matches!(log.append(entry), Err(LogError::BadSignature)));
    }

    #[test]
    fn append_rejects_out_of_order_seq() {
        let key = SigningKey::generate(&mut OsRng);
        let entry = sign_entry(&key, 5, b"hello".to_vec()).unwrap();
        let mut log = Log::new();
        assert!(matches!(
            log.append(entry),
            Err(LogError::OutOfOrder {
                expected: 0,
                got: 5
            })
        ));
    }
}
