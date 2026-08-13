//! Mixes decoded PCM frames from multiple mesh peers into one frame for
//! playback. Sums (not averages) so N speakers sound roughly as loud as
//! they should, with saturating clamp to avoid wraparound distortion when
//! several loud speakers overlap.

use crate::codec::FRAME_SIZE_SAMPLES;

/// Mixes `frames` (each exactly [`FRAME_SIZE_SAMPLES`] samples) into one.
/// An empty input mixes to silence. Frames of the wrong length are skipped
/// rather than panicking — a malformed/short decode from one peer shouldn't
/// crash mixing for everyone else.
pub fn mix(frames: &[Vec<i16>]) -> Vec<i16> {
    let mut out = vec![0i32; FRAME_SIZE_SAMPLES];
    for frame in frames.iter().filter(|f| f.len() == FRAME_SIZE_SAMPLES) {
        for (acc, &sample) in out.iter_mut().zip(frame) {
            *acc += sample as i32;
        }
    }
    out.into_iter()
        .map(|s| s.clamp(i16::MIN as i32, i16::MAX as i32) as i16)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn constant_frame(value: i16) -> Vec<i16> {
        vec![value; FRAME_SIZE_SAMPLES]
    }

    #[test]
    fn no_frames_mixes_to_silence() {
        let mixed = mix(&[]);
        assert_eq!(mixed, vec![0i16; FRAME_SIZE_SAMPLES]);
    }

    #[test]
    fn one_frame_passes_through_unchanged() {
        let frame = constant_frame(1000);
        let mixed = mix(std::slice::from_ref(&frame));
        assert_eq!(mixed, frame);
    }

    #[test]
    fn two_frames_sum() {
        let mixed = mix(&[constant_frame(1000), constant_frame(2000)]);
        assert_eq!(mixed, constant_frame(3000));
    }

    #[test]
    fn overlapping_loud_speakers_clip_instead_of_wrapping() {
        let mixed = mix(&[constant_frame(i16::MAX), constant_frame(i16::MAX)]);
        // Without saturation this would wrap negative; must clamp instead.
        assert_eq!(mixed, constant_frame(i16::MAX));
    }

    #[test]
    fn wrong_length_frame_is_skipped_not_fatal() {
        let short = vec![999i16; 10];
        let mixed = mix(&[constant_frame(500), short]);
        assert_eq!(mixed, constant_frame(500));
    }
}
