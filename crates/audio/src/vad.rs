//! Voice activity detection: cheap energy-threshold gate so a silent
//! participant doesn't transmit. Not ML-based — a full model is out of
//! scope for the MVP; this exists to stop wasted bandwidth/CPU, not to be
//! perfectly accurate.

/// RMS energy threshold above which a frame counts as speech. i16 samples
/// range to 32767; typical room-tone RMS sits well under 200, normal speech
/// well over 500 — this is a conservative middle value meant to be tuned
/// once real recordings are available.
const DEFAULT_THRESHOLD: f32 = 300.0;

/// Consecutive silent frames required before flipping from talking to
/// silent, so a brief dip mid-word doesn't cut the transmission — this is
/// what "hangover" means in VAD terminology.
const HANGOVER_FRAMES: u32 = 10;

pub struct Vad {
    threshold: f32,
    hangover_remaining: u32,
}

impl Vad {
    pub fn new() -> Self {
        Self {
            threshold: DEFAULT_THRESHOLD,
            hangover_remaining: 0,
        }
    }

    pub fn with_threshold(threshold: f32) -> Self {
        Self {
            threshold,
            hangover_remaining: 0,
        }
    }

    fn rms(frame: &[i16]) -> f32 {
        if frame.is_empty() {
            return 0.0;
        }
        let sum_sq: f64 = frame.iter().map(|&s| (s as f64) * (s as f64)).sum();
        ((sum_sq / frame.len() as f64).sqrt()) as f32
    }

    /// Feeds one frame and returns whether it should be transmitted —
    /// either because it's above threshold, or because we're still in the
    /// hangover window after the last frame that was.
    pub fn process(&mut self, frame: &[i16]) -> bool {
        if Self::rms(frame) >= self.threshold {
            self.hangover_remaining = HANGOVER_FRAMES;
            true
        } else if self.hangover_remaining > 0 {
            self.hangover_remaining -= 1;
            true
        } else {
            false
        }
    }
}

impl Default for Vad {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn silence(len: usize) -> Vec<i16> {
        vec![0; len]
    }

    fn loud_tone(len: usize) -> Vec<i16> {
        vec![10_000; len]
    }

    #[test]
    fn silence_is_not_speech() {
        let mut vad = Vad::new();
        assert!(!vad.process(&silence(960)));
    }

    #[test]
    fn loud_frame_is_speech() {
        let mut vad = Vad::new();
        assert!(vad.process(&loud_tone(960)));
    }

    #[test]
    fn hangover_keeps_transmitting_briefly_after_speech_stops() {
        let mut vad = Vad::new();
        assert!(vad.process(&loud_tone(960)));
        // Immediately silent, but still inside the hangover window.
        assert!(vad.process(&silence(960)));
    }

    #[test]
    fn hangover_expires_after_enough_silent_frames() {
        let mut vad = Vad::new();
        vad.process(&loud_tone(960));
        for _ in 0..HANGOVER_FRAMES {
            vad.process(&silence(960));
        }
        assert!(!vad.process(&silence(960)));
    }
}
