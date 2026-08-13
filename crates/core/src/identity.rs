//! Peer identity: an Ed25519 verifying key.

use ed25519_dalek::VerifyingKey;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
pub struct PeerId(pub VerifyingKey);

impl PeerId {
    pub fn as_bytes(&self) -> [u8; 32] {
        self.0.to_bytes()
    }
}

// `VerifyingKey` has no natural ordering; order by encoded bytes so `PeerId`
// can be a `BTreeMap`/`BTreeSet` key (needed for deterministic peer sets later).
impl PartialOrd for PeerId {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for PeerId {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.as_bytes().cmp(&other.as_bytes())
    }
}

impl std::fmt::Display for PeerId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for byte in self.as_bytes() {
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::SigningKey;

    #[test]
    fn display_is_64_hex_chars() {
        let sk = SigningKey::from_bytes(&[7u8; 32]);
        let id = PeerId(sk.verifying_key());
        assert_eq!(id.to_string().len(), 64);
    }
}
