//! Speaker/headphone playback via `cpal`. Mirrors `capture.rs`: consumes
//! fixed-size decoded frames off a channel and feeds them to the output
//! device's callback, converting mono i16 to whatever the device wants.
//!
//! Not covered by automated tests — needs a real output device.

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::collections::VecDeque;
use std::sync::mpsc::Receiver;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum PlaybackError {
    #[error("no default output device found")]
    NoOutputDevice,
    #[error("cpal device config error: {0}")]
    Config(#[from] cpal::DefaultStreamConfigError),
    #[error("cpal stream build error: {0}")]
    BuildStream(#[from] cpal::BuildStreamError),
    #[error("cpal stream play error: {0}")]
    PlayStream(#[from] cpal::PlayStreamError),
}

/// Starts playing frames received on `frame_rx` to the default output
/// device. The returned `cpal::Stream` must be kept alive for playback to
/// continue. Underruns (no frame ready) play silence rather than blocking
/// the audio thread.
pub fn start_playback(frame_rx: Receiver<Vec<i16>>) -> Result<cpal::Stream, PlaybackError> {
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .ok_or(PlaybackError::NoOutputDevice)?;
    let config = device.default_output_config()?;
    let channels = config.channels() as usize;

    let mut pending: VecDeque<i16> = VecDeque::new();

    let stream = device.build_output_stream(
        &config.into(),
        move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
            for frame in data.chunks_mut(channels) {
                if pending.is_empty() {
                    if let Ok(next) = frame_rx.try_recv() {
                        pending.extend(next);
                    }
                }
                let sample = pending.pop_front().unwrap_or(0) as f32 / i16::MAX as f32;
                for out in frame {
                    *out = sample;
                }
            }
        },
        |err| tracing::error!(%err, "audio playback stream error"),
        None,
    )?;
    stream.play()?;
    Ok(stream)
}
