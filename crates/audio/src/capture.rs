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

/// Names of all available input devices, for a UI picker. Best-effort: a
/// device that fails to report its name is skipped rather than failing the
/// whole listing.
pub fn list_input_devices() -> Vec<String> {
    let host = cpal::default_host();
    let Ok(devices) = host.input_devices() else {
        return Vec::new();
    };
    devices.filter_map(|d| d.name().ok()).collect()
}

/// Starts capturing from `device_name` if given and found, falling back to
/// the host's default input device otherwise (including when `device_name`
/// is `None`, or names a device that no longer exists — e.g. unplugged
/// since the picker was populated). Sends complete [`FRAME_SIZE_SAMPLES`]-
/// sample frames (resampled to mono i16) through `frame_tx` as they fill.
/// The returned `cpal::Stream` must be kept alive (dropping it stops
/// capture) — hold it for the lifetime of the call.
pub fn start_capture(
    frame_tx: Sender<Vec<i16>>,
    device_name: Option<&str>,
) -> Result<cpal::Stream, CaptureError> {
    let host = cpal::default_host();
    let device = find_input_device(&host, device_name).ok_or(CaptureError::NoInputDevice)?;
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

/// Resolves `device_name` against the host's input devices, falling back to
/// the default device if not given or not found (logging a warning in the
/// latter case, so a stale saved name doesn't fail silently).
fn find_input_device(host: &cpal::Host, device_name: Option<&str>) -> Option<cpal::Device> {
    if let Some(name) = device_name {
        if let Ok(mut devices) = host.input_devices() {
            if let Some(device) = devices.find(|d| d.name().ok().as_deref() == Some(name)) {
                return Some(device);
            }
        }
        tracing::warn!(device_name = name, "input device not found, using default");
    }
    host.default_input_device()
}
