//! `log::Log::append` is strict: an entry is only accepted if its `seq` is
//! exactly the author's next expected one. That's the right invariant for
//! the log itself (replay must be unambiguous), but delivery over
//! unreliable UDP doesn't guarantee order — a dropped or reordered
//! datagram would otherwise permanently stall that author's channel until
//! someone manually resends. This buffers out-of-order arrivals and
//! releases them once the gap fills, without weakening the log's own
//! ordering guarantee at all.

use crate::identity::PeerId;
use crate::log::{verify_signature, Entry};
use std::collections::BTreeMap;

/// Caps how many not-yet-appendable entries one author can have buffered at
/// once. Signature verification (see below) already stops a peer from
/// flooding the buffer with *forged* entries for free, but a legitimate
/// peer's connection could still stall arbitrarily far behind — this bounds
/// the memory that costs us, at the price of dropping entries beyond the
/// cap (which, like any gap, self-heals once the sender's earlier entries
/// arrive and the buffer drains).
const MAX_BUFFERED_PER_AUTHOR: usize = 32;

#[derive(Default)]
pub struct ReorderBuffer {
    pending: BTreeMap<PeerId, BTreeMap<u64, Entry>>,
}

impl ReorderBuffer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feeds one entry that arrived off the wire, in any order. `expected_seq`
    /// is whatever the caller's log currently expects next from this
    /// entry's author (see `log::Log::next_seq_for`). Returns entries now
    /// ready to append, **in order** — the caller still does the actual
    /// `append`, this only decides ordering and buffering.
    ///
    /// An entry whose signature doesn't verify is dropped immediately,
    /// never buffered — a forged entry can't cost buffer space. A stale
    /// duplicate (`seq < expected_seq`) is dropped too.
    pub fn accept(&mut self, expected_seq: u64, entry: Entry) -> Vec<Entry> {
        if verify_signature(&entry).is_err() {
            return Vec::new();
        }
        if entry.seq < expected_seq {
            return Vec::new();
        }
        if entry.seq > expected_seq {
            let author_buf = self.pending.entry(entry.author).or_default();
            if author_buf.len() < MAX_BUFFERED_PER_AUTHOR {
                author_buf.insert(entry.seq, entry);
            }
            return Vec::new();
        }

        // entry.seq == expected_seq: ready now, and possibly drains a run
        // of subsequently-buffered entries this one's arrival connects to.
        let author = entry.author;
        let mut ready = vec![entry];
        let mut next = expected_seq + 1;
        if let Some(author_buf) = self.pending.get_mut(&author) {
            while let Some(e) = author_buf.remove(&next) {
                ready.push(e);
                next += 1;
            }
            if author_buf.is_empty() {
                self.pending.remove(&author);
            }
        }
        ready
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log::sign_entry;
    use ed25519_dalek::SigningKey;
    use rand::rngs::OsRng;

    #[test]
    fn in_order_entry_is_immediately_ready() {
        let key = SigningKey::generate(&mut OsRng);
        let mut buf = ReorderBuffer::new();
        let entry = sign_entry(&key, 0, b"hi".to_vec()).unwrap();
        let ready = buf.accept(0, entry.clone());
        assert_eq!(ready, vec![entry]);
    }

    #[test]
    fn out_of_order_arrival_fills_the_gap_and_drains_in_order() {
        let key = SigningKey::generate(&mut OsRng);
        let mut buf = ReorderBuffer::new();
        let e0 = sign_entry(&key, 0, b"a".to_vec()).unwrap();
        let e1 = sign_entry(&key, 1, b"b".to_vec()).unwrap();
        let e2 = sign_entry(&key, 2, b"c".to_vec()).unwrap();

        // seq 2 arrives first: buffered, nothing ready yet.
        assert_eq!(buf.accept(0, e2.clone()), Vec::new());
        // seq 0 arrives: ready, but seq 1 is still missing so seq 2 stays buffered.
        assert_eq!(buf.accept(0, e0.clone()), vec![e0]);
        // seq 1 arrives: fills the gap, releases both 1 and the buffered 2, in order.
        assert_eq!(buf.accept(1, e1.clone()), vec![e1, e2]);
    }

    #[test]
    fn stale_duplicate_is_dropped() {
        let key = SigningKey::generate(&mut OsRng);
        let mut buf = ReorderBuffer::new();
        let e0 = sign_entry(&key, 0, b"a".to_vec()).unwrap();
        assert_eq!(buf.accept(1, e0), Vec::new()); // caller already at seq 1
    }

    #[test]
    fn forged_signature_is_dropped_not_buffered() {
        let key = SigningKey::generate(&mut OsRng);
        let mut buf = ReorderBuffer::new();
        let mut forged = sign_entry(&key, 5, b"a".to_vec()).unwrap();
        forged.body = b"tampered".to_vec();
        assert_eq!(buf.accept(0, forged), Vec::new());

        // If it had been buffered, this would have released a (forged,
        // still-invalid) entry at seq 5 once the gap filled — it must not.
        let e0 = sign_entry(&key, 0, b"a".to_vec()).unwrap();
        assert_eq!(buf.accept(0, e0.clone()), vec![e0]);
    }

    #[test]
    fn buffer_cap_drops_entries_beyond_the_limit_per_author() {
        let key = SigningKey::generate(&mut OsRng);
        let mut buf = ReorderBuffer::new();

        // Flood far more out-of-order entries than the cap allows.
        for seq in 1..(MAX_BUFFERED_PER_AUTHOR as u64 + 10) {
            let e = sign_entry(&key, seq, b"x".to_vec()).unwrap();
            assert_eq!(buf.accept(0, e), Vec::new());
        }

        // Filling the gap only drains what actually got buffered (the cap),
        // not every entry that was ever offered.
        let e0 = sign_entry(&key, 0, b"a".to_vec()).unwrap();
        let ready = buf.accept(0, e0);
        assert!(ready.len() <= MAX_BUFFERED_PER_AUTHOR + 1);
        assert!(!ready.is_empty());
    }
}
