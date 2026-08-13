//! Microphone capture via `cpal` (WASAPI on Windows, ALSA on Linux — no
//! extra system dependency on either, per ADR 0007). Runs the platform
//! audio callback on its own thread (cpal streams aren't `Send`) and hands
//! off fixed-size frames through a channel so the rest of the pipeline
//! never touches cpal directly.
//!
//! Not covered by automated tests: it needs a real input device, which
//! isn't available in CI or this sandbox. Verify manually on real hardware
//! before relying on it.

use crate::codec::FRAME_SIZE_SAMPLES;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::sync::mpsc::Sender;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum CaptureError {
    #[error("no default input device found")]
    NoInputDevice,
    #[error("cpal device config error: {0}")]
    Config(#[from] cpal::DefaultStreamConfigError),
    #[error("cpal stream build error: {0}")]
    BuildStream(#[from] cpal::BuildStreamError),
    #[error("cpal stream play error: {0}")]
    PlayStream(#[from] cpal::PlayStreamError),
}

/// Starts capturing from the default input device, sending complete
/// [`FRAME_SIZE_SAMPLES`]-sample frames (resampled to mono i16) through
/// `frame_tx` as they fill. The returned `cpal::Stream` must be kept alive
/// (dropping it stops capture) — hold it for the lifetime of the call.
pub fn start_capture(frame_tx: Sender<Vec<i16>>) -> Result<cpal::Stream, CaptureError> {
    let host = cpal::default_host();
    let device = host
        .default_input_device()
        .ok_or(CaptureError::NoInputDevice)?;
    let config = device.default_input_config()?;
    let channels = config.channels() as usize;

    let mut frame_buf: Vec<i16> = Vec::with_capacity(FRAME_SIZE_SAMPLES);

    let stream = device.build_input_stream(
        &config.into(),
        move |data: &[f32], _: &cpal::InputCallbackInfo| {
            // Downmix to mono by averaging channels, then fixed-size-chunk
            // into frames the Opus encoder can consume.
            for frame in data.chunks(channels) {
                let mono = frame.iter().sum::<f32>() / channels as f32;
                let sample = (mono.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
                frame_buf.push(sample);
                if frame_buf.len() == FRAME_SIZE_SAMPLES {
                    let _ = frame_tx.send(std::mem::replace(
                        &mut frame_buf,
                        Vec::with_capacity(FRAME_SIZE_SAMPLES),
                    ));
                }
            }
        },
        |err| tracing::error!(%err, "audio capture stream error"),
        None,
    )?;
    stream.play()?;
    Ok(stream)
}
