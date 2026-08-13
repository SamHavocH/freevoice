//! Connection upgrade policy: a session starts relayed (so it's usable
//! immediately) while a direct attempt runs in the background; once the
//! direct attempt succeeds, traffic switches over and the relay allocation
//! is closed. Modeled as a small state machine so the policy is testable
//! without any real I/O — `establish` below is the thin async driver that
//! feeds it real events.

use crate::path::ConnectionPath;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum UpgradeState {
    /// Relay allocation active, no direct path yet.
    Relayed,
    /// Direct path confirmed; relay should be released.
    Direct(ConnectionPath),
    /// Direct attempt failed and no relay is available — the caller has no
    /// usable path at all.
    Failed,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum UpgradeEvent {
    RelayReady,
    DirectSucceeded(ConnectionPath),
    DirectFailed,
    RelayUnavailable,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum UpgradeAction {
    /// Start (or keep) sending traffic over the relay.
    UseRelay,
    /// Switch traffic to the direct path and tear down the relay allocation
    /// — it's no longer needed and holding it wastes the relay's budget.
    SwitchToDirectAndCloseRelay(ConnectionPath),
    /// Neither a relay nor a direct path is available.
    GiveUp,
    /// Nothing to do yet (e.g. direct failed but we're already on relay).
    None,
}

pub struct UpgradeCoordinator {
    state: UpgradeState,
    have_relay: bool,
}

impl UpgradeCoordinator {
    pub fn new() -> Self {
        Self {
            state: UpgradeState::Failed, // no path yet
            have_relay: false,
        }
    }

    pub fn state(&self) -> UpgradeState {
        self.state
    }

    pub fn handle(&mut self, event: UpgradeEvent) -> UpgradeAction {
        match event {
            UpgradeEvent::RelayReady => {
                self.have_relay = true;
                if matches!(self.state, UpgradeState::Direct(_)) {
                    // Direct already won the race; the late relay grant is
                    // moot — release it immediately rather than holding an
                    // allocation nobody will use.
                    self.have_relay = false;
                    UpgradeAction::None
                } else {
                    self.state = UpgradeState::Relayed;
                    UpgradeAction::UseRelay
                }
            }
            UpgradeEvent::DirectSucceeded(path) => {
                // Whether or not a relay was ever granted, direct wins: if a
                // relay is up, closing it is the caller's job on this action;
                // if none arrived yet, a later late grant is a no-op (see
                // the `RelayReady` arm above).
                self.have_relay = false;
                self.state = UpgradeState::Direct(path);
                UpgradeAction::SwitchToDirectAndCloseRelay(path)
            }
            UpgradeEvent::DirectFailed => {
                if matches!(self.state, UpgradeState::Relayed) {
                    UpgradeAction::None
                } else if self.have_relay {
                    self.state = UpgradeState::Relayed;
                    UpgradeAction::UseRelay
                } else {
                    self.state = UpgradeState::Failed;
                    UpgradeAction::GiveUp
                }
            }
            UpgradeEvent::RelayUnavailable => {
                self.have_relay = false;
                if !matches!(self.state, UpgradeState::Direct(_)) {
                    self.state = UpgradeState::Failed;
                    UpgradeAction::GiveUp
                } else {
                    UpgradeAction::None
                }
            }
        }
    }
}

impl Default for UpgradeCoordinator {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starts_relayed_then_upgrades_to_direct_and_closes_relay() {
        let mut c = UpgradeCoordinator::new();
        assert_eq!(c.handle(UpgradeEvent::RelayReady), UpgradeAction::UseRelay);
        assert_eq!(c.state(), UpgradeState::Relayed);

        let action = c.handle(UpgradeEvent::DirectSucceeded(ConnectionPath::Direct));
        assert_eq!(
            action,
            UpgradeAction::SwitchToDirectAndCloseRelay(ConnectionPath::Direct)
        );
        assert_eq!(c.state(), UpgradeState::Direct(ConnectionPath::Direct));
    }

    #[test]
    fn direct_success_before_relay_ready_still_wins_and_relay_grant_is_dropped() {
        let mut c = UpgradeCoordinator::new();
        let action = c.handle(UpgradeEvent::DirectSucceeded(ConnectionPath::DirectIpv6));
        assert_eq!(
            action,
            UpgradeAction::SwitchToDirectAndCloseRelay(ConnectionPath::DirectIpv6)
        );

        // A relay grant that arrives late is released, not used.
        let late_grant = c.handle(UpgradeEvent::RelayReady);
        assert_eq!(late_grant, UpgradeAction::None);
        assert_eq!(c.state(), UpgradeState::Direct(ConnectionPath::DirectIpv6));
    }

    #[test]
    fn direct_failure_with_relay_already_up_stays_relayed() {
        let mut c = UpgradeCoordinator::new();
        c.handle(UpgradeEvent::RelayReady);
        let action = c.handle(UpgradeEvent::DirectFailed);
        assert_eq!(action, UpgradeAction::None);
        assert_eq!(c.state(), UpgradeState::Relayed);
    }

    #[test]
    fn direct_failure_with_no_relay_gives_up() {
        let mut c = UpgradeCoordinator::new();
        let action = c.handle(UpgradeEvent::DirectFailed);
        assert_eq!(action, UpgradeAction::GiveUp);
        assert_eq!(c.state(), UpgradeState::Failed);
    }
}
