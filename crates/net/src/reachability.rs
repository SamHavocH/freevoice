//! AutoNAT-style reachability classification via dial-back, no external STUN server.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Reachability {
    /// A peer successfully dialed us back on our declared address.
    Public,
    /// A peer we asked could not reach us on our declared address.
    Private,
    /// No classification attempt has completed yet.
    Unknown,
}

/// Outcome of one dial-back probe: did the prober's connection attempt on our
/// declared address succeed?
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ProbeOutcome {
    Reached,
    Unreachable,
}

/// Classification requires a quorum so a single flaky prober can't flip us to
/// `Private` (or a single lucky one to `Public`) on noise.
#[derive(Debug)]
pub struct Classifier {
    required_agreeing: usize,
    outcomes: Vec<ProbeOutcome>,
}

impl Classifier {
    pub fn new(required_agreeing: usize) -> Self {
        Self {
            required_agreeing,
            outcomes: Vec::new(),
        }
    }

    pub fn record(&mut self, outcome: ProbeOutcome) {
        self.outcomes.push(outcome);
    }

    pub fn classify(&self) -> Reachability {
        let reached = self
            .outcomes
            .iter()
            .filter(|o| matches!(o, ProbeOutcome::Reached))
            .count();
        let unreachable = self.outcomes.len() - reached;

        if reached >= self.required_agreeing {
            Reachability::Public
        } else if unreachable >= self.required_agreeing {
            Reachability::Private
        } else {
            Reachability::Unknown
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_public_after_quorum_of_successful_dialbacks() {
        let mut c = Classifier::new(2);
        assert_eq!(c.classify(), Reachability::Unknown);
        c.record(ProbeOutcome::Reached);
        assert_eq!(c.classify(), Reachability::Unknown);
        c.record(ProbeOutcome::Reached);
        assert_eq!(c.classify(), Reachability::Public);
    }

    #[test]
    fn classifies_private_after_quorum_of_failed_dialbacks() {
        let mut c = Classifier::new(2);
        c.record(ProbeOutcome::Unreachable);
        c.record(ProbeOutcome::Unreachable);
        assert_eq!(c.classify(), Reachability::Private);
    }

    #[test]
    fn mixed_outcomes_below_quorum_stay_unknown() {
        let mut c = Classifier::new(3);
        c.record(ProbeOutcome::Reached);
        c.record(ProbeOutcome::Unreachable);
        assert_eq!(c.classify(), Reachability::Unknown);
    }
}
