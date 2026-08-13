//! Opus encode/decode, mono, 48kHz — WebRTC's usual voice configuration.

use audiopus::coder::{Decoder as OpusDecoder, Encoder as OpusEncoder};
use audiopus::{Application, Channels, SampleRate};
use thiserror::Error;

pub const SAMPLE_RATE_HZ: u32 = 48_000;
/// 20ms frames at 48kHz mono — the standard low-latency voice frame size.
pub const FRAME_SIZE_SAMPLES: usize = 960;
const MAX_ENCODED_BYTES: usize = 4000;

#[derive(Debug, Error)]
pub enum CodecError {
    #[error("opus error: {0}")]
    Opus(#[from] audiopus::Error),
    #[error("input frame must be exactly {FRAME_SIZE_SAMPLES} samples, got {0}")]
    WrongFrameSize(usize),
}

pub struct Encoder(OpusEncoder);

impl Encoder {
    pub fn new() -> Result<Self, CodecError> {
        Ok(Self(OpusEncoder::new(
            SampleRate::Hz48000,
            Channels::Mono,
            Application::Voip,
        )?))
    }

    /// Encodes exactly one 20ms frame ([`FRAME_SIZE_SAMPLES`] samples) into
    /// Opus bytes.
    pub fn encode_frame(&self, pcm: &[i16]) -> Result<Vec<u8>, CodecError> {
        if pcm.len() != FRAME_SIZE_SAMPLES {
            return Err(CodecError::WrongFrameSize(pcm.len()));
        }
        let mut out = vec![0u8; MAX_ENCODED_BYTES];
        let n = self.0.encode(pcm, &mut out)?;
        out.truncate(n);
        Ok(out)
    }
}

pub struct Decoder(OpusDecoder);

impl Decoder {
    pub fn new() -> Result<Self, CodecError> {
        Ok(Self(OpusDecoder::new(SampleRate::Hz48000, Channels::Mono)?))
    }

    /// Decodes one Opus packet into a [`FRAME_SIZE_SAMPLES`]-sample PCM frame.
    pub fn decode_frame(&mut self, packet: &[u8]) -> Result<Vec<i16>, CodecError> {
        let mut out = vec![0i16; FRAME_SIZE_SAMPLES];
        let n = self.0.decode(Some(packet), out.as_mut_slice(), false)?;
        out.truncate(n);
        Ok(out)
    }

    /// Decodes a lost/missing packet via Opus's built-in concealment,
    /// producing a plausible continuation instead of silence or a click.
    pub fn decode_loss_concealment(&mut self) -> Result<Vec<i16>, CodecError> {
        let mut out = vec![0i16; FRAME_SIZE_SAMPLES];
        let n = self.0.decode(None::<&[u8]>, out.as_mut_slice(), false)?;
        out.truncate(n);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine_frame(freq_hz: f32) -> Vec<i16> {
        (0..FRAME_SIZE_SAMPLES)
            .map(|i| {
                let t = i as f32 / SAMPLE_RATE_HZ as f32;
                let sample = (t * freq_hz * std::f32::consts::TAU).sin();
                (sample * i16::MAX as f32 * 0.5) as i16
            })
            .collect()
    }

    #[test]
    fn round_trip_encode_decode_preserves_frame_length() {
        let encoder = Encoder::new().unwrap();
        let mut decoder = Decoder::new().unwrap();
        let input = sine_frame(440.0);

        let packet = encoder.encode_frame(&input).unwrap();
        assert!(!packet.is_empty());
        assert!(packet.len() < input.len() * 2, "opus should compress");

        let output = decoder.decode_frame(&packet).unwrap();
        assert_eq!(output.len(), FRAME_SIZE_SAMPLES);
    }

    #[test]
    fn wrong_frame_size_is_rejected() {
        let encoder = Encoder::new().unwrap();
        let err = encoder.encode_frame(&[0i16; 100]).unwrap_err();
        assert!(matches!(err, CodecError::WrongFrameSize(100)));
    }

    #[test]
    fn loss_concealment_produces_a_full_frame() {
        let mut decoder = Decoder::new().unwrap();
        // Prime the decoder with one real frame first — concealment
        // extrapolates from prior state.
        let encoder = Encoder::new().unwrap();
        let packet = encoder.encode_frame(&sine_frame(220.0)).unwrap();
        decoder.decode_frame(&packet).unwrap();

        let concealed = decoder.decode_loss_concealment().unwrap();
        assert_eq!(concealed.len(), FRAME_SIZE_SAMPLES);
    }
}
