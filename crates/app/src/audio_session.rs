//! Bridges `corrente_audio`'s device I/O (real cpal streams, driven from
//! their own OS callback thread — see `capture.rs`/`playback.rs`) to the
//! async mesh send/receive loops.
//!
//! **Not covered by automated tests** — needs real hardware and a live
//! mesh to verify. See CLAUDE.md.
//!
//! **Known limitation:** `run_inbound` decodes and forwards each arriving
//! peer's frame as soon as it lands, one at a time. That's correct for a
//! single active speaker, but true multi-speaker mixing needs frames from
//! every currently-active sender collected within the same ~20ms window
//! before calling `corrente_audio::mixer::mix` — a proper jitter buffer /
//! output scheduler, which isn't built yet. With one frame,
//! `mixer::mix` is a documented no-op pass-through (see its own tests), so
//! this degrades to "whoever's packet arrives first this tick is heard,"
//! not silence or corruption — but it is not real mixing.

use anyhow::Result;
use corrente_audio::aec::NoopEchoCanceller;
use corrente_audio::codec::FRAME_SIZE_SAMPLES;
use corrente_audio::pipeline::{InboundPipeline, OutboundPipeline};
use corrente_core::PeerId;
use corrente_net::audio_mesh::{recv_datagram, AudioMesh};
use dioxus::prelude::{Signal, WritableExt};
use std::collections::HashMap;
use std::sync::mpsc as std_mpsc;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::UdpSocket;
use tokio::sync::mpsc as tokio_mpsc;
use tokio::sync::Mutex;

/// How long to keep the "recebendo áudio" indicator lit after the last
/// frame — long enough to not flicker between individual 20ms packets
/// (which don't arrive perfectly evenly), short enough to read as "off"
/// promptly once the peer actually stops talking.
const RECEIVE_IDLE_TIMEOUT: Duration = Duration::from_millis(400);

/// Starts real microphone capture on its own OS thread (cpal streams can't
/// move across an async task boundary) and bridges it into an async
/// channel. Keep the returned `cpal::Stream` alive for the session's
/// lifetime — dropping it stops capture.
pub fn spawn_capture_bridge(
    device_name: Option<&str>,
) -> Result<(cpal::Stream, tokio_mpsc::UnboundedReceiver<Vec<i16>>)> {
    let (std_tx, std_rx) = std_mpsc::channel();
    let stream = corrente_audio::capture::start_capture(std_tx, device_name)?;
    let (tokio_tx, tokio_rx) = tokio_mpsc::unbounded_channel();
    std::thread::spawn(move || {
        while let Ok(frame) = std_rx.recv() {
            if tokio_tx.send(frame).is_err() {
                break;
            }
        }
    });
    Ok((stream, tokio_rx))
}

/// Starts real speaker/headphone playback. `playback_tx` (returned) can be
/// fed directly from async code — `std::sync::mpsc::Sender::send` on this
/// unbounded channel never blocks.
pub fn spawn_playback(
    device_name: Option<&str>,
) -> Result<(cpal::Stream, std_mpsc::Sender<Vec<i16>>)> {
    let (tx, rx) = std_mpsc::channel();
    let stream = corrente_audio::playback::start_playback(rx, device_name)?;
    Ok((stream, tx))
}

/// Runs forever: pulls captured frames off `mic_rx`, runs them through
/// AEC+VAD+Opus, and sends whatever the pipeline judges is speech to every
/// peer in `mesh`. The AEC reference signal is silence — there's no
/// far-end-echo source to cancel yet since the MVP assumes headphones (see
/// ADR 0006), so `NoopEchoCanceller` never needs a real reference anyway.
pub async fn run_outbound(
    mut mic_rx: tokio_mpsc::UnboundedReceiver<Vec<i16>>,
    socket: Arc<UdpSocket>,
    mesh: Arc<Mutex<AudioMesh>>,
    mut sending: Signal<bool>,
) -> Result<()> {
    let mut pipeline = OutboundPipeline::new(Box::new(NoopEchoCanceller))?;
    let silence = vec![0i16; FRAME_SIZE_SAMPLES];
    let mut seq = 0u64;
    while let Some(mut frame) = mic_rx.recv().await {
        // A capture callback fires every ~20ms regardless of speech, so
        // this alone is a fine-grained enough "am I sending right now"
        // signal — no separate decay timer needed, unlike the receive
        // side (see `run_inbound`), which has no equivalent heartbeat.
        match pipeline.process(&mut frame, &silence)? {
            Some(packet) => {
                sending.set(true);
                mesh.lock().await.send_frame(&socket, seq, packet).await?;
                seq += 1;
            }
            None => sending.set(false),
        }
    }
    Ok(())
}

/// Runs forever: receives one frame at a time from any mesh peer, decodes
/// it with that peer's own `InboundPipeline` (Opus decoder state is
/// per-sender and must not be shared across peers), and forwards the
/// decoded PCM to playback. See the module docs for the multi-speaker
/// mixing limitation.
///
/// The blocking receive (`recv_datagram`) deliberately runs *without*
/// holding `mesh`'s lock — see that function's doc comment. Only the
/// registration check afterward takes the lock, and only briefly.
pub async fn run_inbound(
    socket: Arc<UdpSocket>,
    mesh: Arc<Mutex<AudioMesh>>,
    playback_tx: std_mpsc::Sender<Vec<i16>>,
    mut receiving: Signal<bool>,
) -> Result<()> {
    let mut decoders: HashMap<PeerId, InboundPipeline> = HashMap::new();
    loop {
        // Unlike outbound, nothing calls this loop on a regular cadence —
        // a quiet peer just means no datagram ever arrives. Timing the
        // wait out is what turns the indicator back off once they stop
        // talking, instead of it staying lit forever after the last frame.
        let received = tokio::time::timeout(RECEIVE_IDLE_TIMEOUT, recv_datagram(&socket)).await;
        let (from, _seq, packet, from_addr) = match received {
            Ok(result) => result?,
            Err(_timed_out) => {
                receiving.set(false);
                continue;
            }
        };
        if !mesh.lock().await.is_registered(&from, &from_addr) {
            continue; // not a registered peer at that address
        }
        receiving.set(true);
        let decoder = match decoders.entry(from) {
            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::hash_map::Entry::Vacant(v) => v.insert(InboundPipeline::new()?),
        };
        let pcm = decoder.process(Some(&packet))?;
        let mixed = corrente_audio::mixer::mix(&[pcm]);
        let _ = playback_tx.send(mixed);
    }
}
