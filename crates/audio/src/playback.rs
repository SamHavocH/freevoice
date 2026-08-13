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

/// Names of all available output devices, for a UI picker. Best-effort: a
/// device that fails to report its name is skipped rather than failing the
/// whole listing.
pub fn list_output_devices() -> Vec<String> {
    let host = cpal::default_host();
    let Ok(devices) = host.output_devices() else {
        return Vec::new();
    };
    devices.filter_map(|d| d.name().ok()).collect()
}

/// Starts playing frames received on `frame_rx` to `device_name` if given
/// and found, falling back to the host's default output device otherwise
/// (including when `device_name` is `None`, or names a device that no
/// longer exists). The returned `cpal::Stream` must be kept alive for
/// playback to continue. Underruns (no frame ready) play silence rather
/// than blocking the audio thread.
pub fn start_playback(
    frame_rx: Receiver<Vec<i16>>,
    device_name: Option<&str>,
) -> Result<cpal::Stream, PlaybackError> {
    let host = cpal::default_host();
    let device = find_output_device(&host, device_name).ok_or(PlaybackError::NoOutputDevice)?;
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

/// Resolves `device_name` against the host's output devices, falling back
/// to the default device if not given or not found (logging a warning in
/// the latter case, so a stale saved name doesn't fail silently).
fn find_output_device(host: &cpal::Host, device_name: Option<&str>) -> Option<cpal::Device> {
    if let Some(name) = device_name {
        if let Ok(mut devices) = host.output_devices() {
            if let Some(device) = devices.find(|d| d.name().ok().as_deref() == Some(name)) {
                return Some(device);
            }
        }
        tracing::warn!(device_name = name, "output device not found, using default");
    }
    host.default_output_device()
}
