//! Synchronized simultaneous-open hole punching.
//!
//! Both sides learn each other's candidate address via signaling, then must
//! send their first UDP packet at (as close as possible to) the same wall-clock
//! instant — that's what opens both NAT mappings before either side's packet
//! arrives and gets dropped as unsolicited. We don't have synchronized clocks,
//! so we derive a delay from a measured round-trip time to the signaling peer:
//! by the time our "punch now" message reaches them, half the RTT has already
//! elapsed, so waiting an extra `rtt / 2` after *sending* it lines both sides up.

use std::time::Duration;

/// How long to wait, after sending a "start punching" signal to the peer,
/// before actually dialing — so the peer's receipt of that signal and our
/// local dial happen at roughly the same real time.
pub fn dial_delay(measured_rtt_to_signaling_peer: Duration) -> Duration {
    measured_rtt_to_signaling_peer / 2
}

/// Both sides independently compute this from their own RTT measurement, so
/// the two delays won't be identical — but each is within half of one RTT's
/// measurement error of the other, which is the best achievable without a
/// shared clock.
///
/// Number of simultaneous dial attempts to fire once the delay elapses.
/// A single packet can be lost to jitter or an intervening NAT rebinding
/// its mapping between attempts, so we send a short burst instead of one shot.
pub const PUNCH_BURST_COUNT: u32 = 4;
pub const PUNCH_BURST_SPACING: Duration = Duration::from_millis(50);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delay_is_half_rtt() {
        assert_eq!(
            dial_delay(Duration::from_millis(100)),
            Duration::from_millis(50)
        );
    }

    #[test]
    fn zero_rtt_means_no_delay() {
        assert_eq!(dial_delay(Duration::ZERO), Duration::ZERO);
    }
}
