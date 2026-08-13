//! Composes the per-frame pipeline: AEC → VAD gate → Opus encode on the way
//! out, Opus decode (with loss concealment) on the way in. Deliberately
//! independent of `cpal`/networking — those are transport-specific glue
//! that belongs in `app`; this is the part worth testing without hardware
//! or a socket.

use crate::aec::EchoCanceller;
use crate::codec::{CodecError, Decoder, Encoder};
use crate::vad::Vad;

pub struct OutboundPipeline {
    aec: Box<dyn EchoCanceller>,
    vad: Vad,
    encoder: Encoder,
}

impl OutboundPipeline {
    pub fn new(aec: Box<dyn EchoCanceller>) -> Result<Self, CodecError> {
        Ok(Self {
            aec,
            vad: Vad::new(),
            encoder: Encoder::new()?,
        })
    }

    /// Runs one captured frame through AEC then the VAD gate, encoding to
    /// Opus only if the VAD judges it speech. `mic_frame` is echo-cancelled
    /// in place. Returns `None` when the frame is silence — the caller
    /// sends nothing over the network, saving bandwidth.
    pub fn process(
        &mut self,
        mic_frame: &mut [i16],
        reference_frame: &[i16],
    ) -> Result<Option<Vec<u8>>, CodecError> {
        self.aec.process(mic_frame, reference_frame);
        if !self.vad.process(mic_frame) {
            return Ok(None);
        }
        Ok(Some(self.encoder.encode_frame(mic_frame)?))
    }
}

pub struct InboundPipeline {
    decoder: Decoder,
}

impl InboundPipeline {
    pub fn new() -> Result<Self, CodecError> {
        Ok(Self {
            decoder: Decoder::new()?,
        })
    }

    /// Decodes one inbound Opus packet, or runs loss concealment when
    /// `packet` is `None` (a frame never arrived — VAD silence looks
    /// identical to loss at the receiver, so the caller must track
    /// sequence numbers itself to tell them apart; this just decodes
    /// whatever it's given).
    pub fn process(&mut self, packet: Option<&[u8]>) -> Result<Vec<i16>, CodecError> {
        match packet {
            Some(bytes) => self.decoder.decode_frame(bytes),
            None => self.decoder.decode_loss_concealment(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aec::NoopEchoCanceller;
    use crate::codec::FRAME_SIZE_SAMPLES;

    fn sine_frame(freq_hz: f32, amplitude: f32) -> Vec<i16> {
        (0..FRAME_SIZE_SAMPLES)
            .map(|i| {
                let t = i as f32 / crate::codec::SAMPLE_RATE_HZ as f32;
                let sample = (t * freq_hz * std::f32::consts::TAU).sin();
                (sample * i16::MAX as f32 * amplitude) as i16
            })
            .collect()
    }

    #[test]
    fn loud_frame_produces_a_packet() {
        let mut pipeline = OutboundPipeline::new(Box::new(NoopEchoCanceller)).unwrap();
        let mut mic = sine_frame(440.0, 0.5);
        let reference = vec![0i16; FRAME_SIZE_SAMPLES];
        let packet = pipeline.process(&mut mic, &reference).unwrap();
        assert!(packet.is_some());
        assert!(!packet.unwrap().is_empty());
    }

    #[test]
    fn silent_frame_is_gated_out() {
        let mut pipeline = OutboundPipeline::new(Box::new(NoopEchoCanceller)).unwrap();
        let mut mic = vec![0i16; FRAME_SIZE_SAMPLES];
        let reference = vec![0i16; FRAME_SIZE_SAMPLES];
        let packet = pipeline.process(&mut mic, &reference).unwrap();
        assert!(packet.is_none());
    }

    #[test]
    fn round_trip_through_both_pipelines() {
        let mut outbound = OutboundPipeline::new(Box::new(NoopEchoCanceller)).unwrap();
        let mut inbound = InboundPipeline::new().unwrap();

        let mut mic = sine_frame(220.0, 0.5);
        let reference = vec![0i16; FRAME_SIZE_SAMPLES];
        let packet = outbound.process(&mut mic, &reference).unwrap().unwrap();

        let decoded = inbound.process(Some(&packet)).unwrap();
        assert_eq!(decoded.len(), FRAME_SIZE_SAMPLES);
    }

    #[test]
    fn missing_packet_still_yields_a_full_frame_via_concealment() {
        let mut outbound = OutboundPipeline::new(Box::new(NoopEchoCanceller)).unwrap();
        let mut inbound = InboundPipeline::new().unwrap();

        // Prime the decoder with a real frame first.
        let mut mic = sine_frame(220.0, 0.5);
        let reference = vec![0i16; FRAME_SIZE_SAMPLES];
        let packet = outbound.process(&mut mic, &reference).unwrap().unwrap();
        inbound.process(Some(&packet)).unwrap();

        let concealed = inbound.process(None).unwrap();
        assert_eq!(concealed.len(), FRAME_SIZE_SAMPLES);
    }
}
