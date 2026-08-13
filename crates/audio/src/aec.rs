//! Acoustic echo cancellation slot. Deliberately deferred for the MVP (see
//! ADR 0006 / CLAUDE.md) — the MVP assumes headphones and the UI must warn
//! about it. This trait exists so a real AEC (e.g. wrapping
//! `webrtc-audio-processing`) can be dropped in later without touching the
//! rest of the pipeline.

pub trait EchoCanceller: Send {
    /// Processes one captured mic frame in place, given the far-end
    /// (speaker) reference frame that was just played. Both frames are the
    /// same length ([`crate::codec::FRAME_SIZE_SAMPLES`]).
    fn process(&mut self, mic_frame: &mut [i16], reference_frame: &[i16]);
}

/// Does nothing. The MVP's only implementation — headphones make echo
/// physically impossible, so there's nothing to cancel.
pub struct NoopEchoCanceller;

impl EchoCanceller for NoopEchoCanceller {
    fn process(&mut self, _mic_frame: &mut [i16], _reference_frame: &[i16]) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noop_leaves_mic_frame_unchanged() {
        let mut aec = NoopEchoCanceller;
        let mut mic = vec![1i16, 2, 3];
        let reference = vec![9i16, 9, 9];
        aec.process(&mut mic, &reference);
        assert_eq!(mic, vec![1, 2, 3]);
    }
}
