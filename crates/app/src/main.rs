//! Desktop binary entry point.
//!
//! **Not covered by automated tests** — this is the UI/hardware wiring
//! layer; every piece it composes is tested on its own elsewhere in the
//! workspace (see `session.rs`/`audio_session.rs` doc comments and
//! CLAUDE.md's M2/M3 status). Needs a human running the app on real
//! hardware, with a second real instance to talk to, to verify.
//!
//! The room owner's instance starts its own `LocalSignalingServer`
//! (dev-only — see `corrente_signal`) and shows an invite link (see
//! `corrente_core::invite`) once connected. A second instance joins by
//! pasting that link, or by typing the signaling address/room id/owner id
//! by hand — the manual form still exists as a fallback for whenever the
//! link can't be copy-pasted (e.g. read aloud over voice chat).

mod audio_session;
mod session;

use corrente_core::invite::Invitation;
use corrente_core::room::RoomId;
use corrente_core::PeerId;
use dioxus::prelude::*;
use ed25519_dalek::VerifyingKey;
use session::Session;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;

fn main() {
    // Default to verbose logging for our own crates regardless of RUST_LOG,
    // so a manual test session always leaves a trail — set RUST_LOG to
    // override (e.g. `RUST_LOG=warn` to quiet it down).
    let filter = tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        tracing_subscriber::EnvFilter::new(
            "info,corrente_app=debug,corrente_net=debug,corrente_core=debug,corrente_signal=debug",
        )
    });
    tracing_subscriber::fmt().with_env_filter(filter).init();

    // Fixed 2:3 (width:height) window, not resizable — this is a chat
    // sidebar, not a document window, so a locked narrow-tall shape beats
    // fighting a free-form layout at arbitrary aspect ratios.
    let window = dioxus::desktop::WindowBuilder::new()
        .with_title("corrente")
        .with_inner_size(dioxus::desktop::LogicalSize::new(480.0, 720.0))
        .with_resizable(false);
    let config = dioxus::desktop::Config::new().with_window(window);
    dioxus::LaunchBuilder::desktop()
        .with_cfg(config)
        .launch(App);
}

/// Escapes `s` as a JS double-quoted string literal, for building a small
/// `evaluate_script` call — not a general JS encoder, just enough for the
/// plain-ASCII ids/links/hex this app ever copies.
fn js_string_literal(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Copies `text` to the system clipboard via the webview's own JS engine —
/// there's no native clipboard-write API in `dioxus_desktop` itself.
///
/// Uses the legacy `document.execCommand('copy')` path (a hidden, selected
/// textarea) rather than `navigator.clipboard.writeText` — the modern
/// Clipboard API needs a `clipboard-write` permission grant that a bare
/// `wry`/WebView2 host doesn't have, and it fails there silently (the
/// promise just rejects; `evaluate_script`'s `Result` only reflects whether
/// the script was submitted, not whether it succeeded). A live test caught
/// exactly this: the button "worked" (no error), but the clipboard was
/// never actually written, so the pasted link was silently stale.
/// `execCommand('copy')` runs synchronously inside the click handler's user
/// gesture and needs no extra permission.
fn copy_to_clipboard(text: &str) {
    let js = format!(
        "(function(){{ \
           var ta = document.createElement('textarea'); \
           ta.value = {}; \
           ta.style.position = 'fixed'; \
           ta.style.left = '-9999px'; \
           document.body.appendChild(ta); \
           ta.focus(); \
           ta.select(); \
           document.execCommand('copy'); \
           document.body.removeChild(ta); \
         }})();",
        js_string_literal(text)
    );
    if let Err(e) = dioxus::desktop::window().webview.evaluate_script(&js) {
        tracing::warn!(%e, "clipboard copy failed");
    }
}

/// Spawns the two long-running audio tasks for `session`: capture -> AEC ->
/// VAD -> Opus -> mesh, and mesh -> Opus -> playback. The `cpal::Stream`s
/// are intentionally leaked (`mem::forget`) rather than stored — this
/// session is meant to run for the rest of the process's life, so there's
/// no point tracking a handle just to drop it on exit.
#[allow(clippy::too_many_arguments)]
fn start_audio(
    session: Arc<Mutex<Session>>,
    input_device: Option<String>,
    output_device: Option<String>,
    audio_sending: Signal<bool>,
    audio_receiving: Signal<bool>,
) {
    let s = session.clone();
    spawn(async move {
        let (mic_stream, mic_rx) =
            match audio_session::spawn_capture_bridge(input_device.as_deref()) {
                Ok(v) => v,
                Err(e) => {
                    tracing::error!(%e, "capture unavailable");
                    return;
                }
            };
        std::mem::forget(mic_stream);
        let (socket, mesh) = {
            let guard = s.lock().await;
            (guard.audio_socket_handle(), guard.audio_mesh_handle())
        };
        if let Err(e) = audio_session::run_outbound(mic_rx, socket, mesh, audio_sending).await {
            tracing::error!(%e, "outbound audio task ended");
        }
    });

    spawn(async move {
        let (playback_stream, playback_tx) =
            match audio_session::spawn_playback(output_device.as_deref()) {
                Ok(v) => v,
                Err(e) => {
                    tracing::error!(%e, "playback unavailable");
                    return;
                }
            };
        std::mem::forget(playback_stream);
        let (socket, mesh) = {
            let guard = session.lock().await;
            (guard.audio_socket_handle(), guard.audio_mesh_handle())
        };
        if let Err(e) =
            audio_session::run_inbound(socket, mesh, playback_tx, audio_receiving).await
        {
            tracing::error!(%e, "inbound audio task ended");
        }
    });
}

/// Re-renders `view` from `session`'s current room log — the single source
/// of truth for what's shown, whether the entry was posted locally or
/// arrived over the network.
async fn refresh_log(session: &Arc<Mutex<Session>>, mut view: Signal<Vec<String>>) {
    let guard = session.lock().await;
    let rendered = guard
        .entries()
        .iter()
        .map(|entry| {
            let author = entry.author;
            match corrente_core::message::decode_body(&entry.body) {
                Ok(body) => match body.content {
                    corrente_core::message::MessageContent::Text(text) => {
                        format!("{author}: {text}")
                    }
                    corrente_core::message::MessageContent::Join => format!("{author} entrou"),
                    corrente_core::message::MessageContent::Leave => format!("{author} saiu"),
                },
                Err(_) => format!("{author}: <mensagem não decodificável>"),
            }
        })
        .collect();
    view.set(rendered);
}

/// Runs forever, applying every inbound room-message datagram and
/// re-rendering `view` after each one.
///
/// Reads off the socket *before* touching the session lock — `recv_from`
/// can block indefinitely waiting for a peer that may never send anything,
/// and holding the lock across that wait previously starved every other
/// `Session` method (send_text included) for as long as this loop had
/// nothing to receive, which looked exactly like "clicking Enviar does
/// nothing."
fn start_room_receiver(session: Arc<Mutex<Session>>, view: Signal<Vec<String>>) {
    spawn(async move {
        let socket = {
            let guard = session.lock().await;
            guard.room_socket_handle()
        };
        let mut buf = vec![0u8; 2048];
        loop {
            let (n, from) = match socket.recv_from(&mut buf).await {
                Ok(v) => v,
                Err(e) => {
                    tracing::error!(%e, "room socket recv failed; receive task ended");
                    break;
                }
            };
            tracing::debug!(%from, bytes = n, "room datagram received");
            let apply_result = {
                let mut guard = session.lock().await;
                guard.apply_room_bytes(&buf[..n])
            };
            if let Err(e) = apply_result {
                tracing::warn!(error = %format!("{e:#}"), "failed to apply inbound room entry");
                continue;
            }
            refresh_log(&session, view).await;
        }
    });
}

/// Manual clicks on two different windows are never perfectly
/// synchronized, and a single hole-punch attempt only gets a ~500ms window
/// (see `connection::HOLE_PUNCH_TIMEOUT`) to land — a real live test
/// confirmed exactly this failure mode: the room-creator side connected on
/// the first try, but the joining side's identical call missed by a
/// timing margin and failed clean. Retrying several short attempts a beat
/// apart is a much cheaper fix than requiring exact synchronization, and
/// each retry sends a fresh offer, so it also tolerates the other side
/// clicking Conectar late.
const CONNECT_RETRY_ATTEMPTS: u32 = 8;
const CONNECT_RETRY_GAP: Duration = Duration::from_millis(400);

async fn connect_with_retry(
    session: &Arc<Mutex<Session>>,
    peer_id: PeerId,
) -> anyhow::Result<corrente_net::path::ConnectionPath> {
    // Handles are cloned out under a brief lock; the actual network
    // exchange below never touches the session lock at all — see
    // `session::ConnectHandles`'s doc comment for why that split exists
    // (a real live test caught send_text stuck behind a connect attempt's
    // lock, the same bug shape as the earlier receive-loop deadlock).
    let handles = session.lock().await.connect_handles();

    let mut last_err = None;
    for attempt in 1..=CONNECT_RETRY_ATTEMPTS {
        tracing::info!(%peer_id, attempt, "attempting connect_to_peer");
        let result =
            session::connect_to_peer(&handles, peer_id, Duration::from_millis(50), None).await;
        match result {
            Ok((path, room_link)) => {
                tracing::info!(%peer_id, attempt, ?path, "connected to peer");
                session.lock().await.apply_room_link(peer_id, room_link);
                return Ok(path);
            }
            Err(e) => {
                tracing::warn!(%peer_id, attempt, error = %format!("{e:#}"), "connect_to_peer attempt failed");
                last_err = Some(e);
                tokio::time::sleep(CONNECT_RETRY_GAP).await;
            }
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow::anyhow!("no connect attempts were made")))
}

/// Connects to `peer_id` and, on success, registers it as a link — see
/// `connect_with_retry`'s doc comment for why this retries. There's no
/// signaling-driven auto-connect yet (that needs the shared message-router
/// infrastructure noted in CLAUDE.md), so this is deliberately a manual,
/// symmetric action on both ends: the "Conectar a peer" button below
/// exists for exactly this.
async fn connect_peer(
    session: &Arc<Mutex<Session>>,
    peer_id: PeerId,
    mut status: Signal<String>,
    mut has_peer_link: Signal<bool>,
) {
    match connect_with_retry(session, peer_id).await {
        Ok(path) => {
            has_peer_link.set(true);
            status.set(format!("conectado a {peer_id}: {path:?}"));
        }
        Err(e) => status.set(format!("falha ao conectar a {peer_id}: {e:#}")),
    }
}

/// Shared by the manual-fields form and the invite-link form — both just
/// need to arrive at a `(signaling_addr, room_id, owner_id)` triple, then
/// join and connect identically.
#[allow(clippy::too_many_arguments)]
async fn attempt_join(
    signaling_addr: SocketAddr,
    room_id: RoomId,
    owner_id: PeerId,
    mut session: Signal<Option<Arc<Mutex<Session>>>>,
    messages: Signal<Vec<String>>,
    mut status: Signal<String>,
    mut my_peer_id: Signal<Option<String>>,
    mut has_peer_link: Signal<bool>,
    audio_sending: Signal<bool>,
    audio_receiving: Signal<bool>,
    input_device: Option<String>,
    output_device: Option<String>,
) {
    tracing::info!(%signaling_addr, %room_id, %owner_id, "attempting join_room");
    match Session::join_room(signaling_addr, room_id, owner_id).await {
        Ok(s) => {
            let self_id = s.self_id();
            tracing::info!(%self_id, "join_room connected to signaling; connecting to owner");
            // Both sides must call connect_to_peer independently for the
            // hole punch to work (see connect_peer's doc comment) — show
            // this peer's id *now*, before the up-to-30s wait, so the user
            // has time to send it to the owner (out of band) to paste into
            // "Conectar a peer" while this is still waiting.
            my_peer_id.set(Some(self_id.to_string()));
            status.set("entrando…".to_string());
            let s = Arc::new(Mutex::new(s));
            if let Err(e) = connect_with_retry(&s, owner_id).await {
                tracing::error!(error = %format!("{e:#}"), "connect_to_peer(owner) failed");
                status.set(format!("falha ao conectar ao dono: {e:#}"));
                return;
            }
            tracing::info!(%self_id, "connected to owner");
            has_peer_link.set(true);
            // Posting Join only now — after the owner link exists — is
            // deliberate: a real live test found that posting it earlier
            // (before any link was registered) meant `broadcast` silently
            // dropped it ("no links registered, entry goes nowhere"), which
            // permanently orphaned this peer's sequence numbering. The
            // owner's `ReorderBuffer` then buffered every later message
            // from this peer forever waiting for that missing seq 0 —
            // decoded (visible in the log) but never applied, so it never
            // rendered. Posting Join after the link exists means it's
            // actually delivered, so there's no gap to wait for.
            if let Err(e) = s.lock().await.join().await {
                tracing::error!(error = %format!("{e:#}"), "post Join failed");
                status.set(format!("falha ao postar Join: {e:#}"));
                return;
            }
            status.set("entrou na sala.".to_string());
            session.set(Some(s.clone()));
            start_audio(
                s.clone(),
                input_device,
                output_device,
                audio_sending,
                audio_receiving,
            );
            start_room_receiver(s.clone(), messages);
            refresh_log(&s, messages).await;
        }
        Err(e) => {
            tracing::error!(error = %format!("{e:#}"), "join_room failed");
            status.set(format!("falha ao entrar na sala: {e:#}"));
        }
    }
}

fn parse_peer_id(hex: &str) -> Option<PeerId> {
    let bytes: [u8; 32] = hex_to_bytes32(hex)?;
    VerifyingKey::from_bytes(&bytes).ok().map(PeerId)
}

fn parse_room_id(hex: &str) -> Option<RoomId> {
    hex_to_bytes32(hex).map(RoomId)
}

fn hex_to_bytes32(hex: &str) -> Option<[u8; 32]> {
    if hex.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for i in 0..32 {
        out[i] = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

#[component]
fn App() -> Element {
    let mut session = use_signal(|| None::<Arc<Mutex<Session>>>);
    let messages = use_signal(Vec::<String>::new);
    let mut input = use_signal(String::new);
    let mut status = use_signal(|| "".to_string());
    // Set once we have something copy-able to show — kept out of `status`
    // so the link/id never has to be displayed in full, just offered as a
    // one-click copy.
    let mut invite_link = use_signal(|| None::<String>);
    let mut my_peer_id = use_signal(|| None::<String>);
    // Tracks whether at least one peer link is registered — `broadcast()`
    // silently drops entries when this is false (logs a WARN, but the
    // sender's UI never showed anything), which a live test showed looking
    // exactly like "messages only go one way": whichever side clicked
    // Enviar before its own "Conectar a peer" finished lost that message
    // forever, no error, no trace in the UI.
    let has_peer_link = use_signal(|| false);
    // Lit by the audio tasks (see `audio_session.rs`) whenever this
    // instance is actually sending/receiving an Opus frame right now — a
    // side-by-side pair of these across two windows is the visual "is
    // audio really flowing" check requested after the text-sync bugs.
    let audio_sending = use_signal(|| false);
    let audio_receiving = use_signal(|| false);
    // Guards against a double click firing two concurrent create/join
    // attempts — that's what generated four different random identities
    // trying to join the same room during the first manual test (each
    // click spawns a brand new Session, since identity is generated fresh
    // every time).
    let mut busy = use_signal(|| false);

    let mut join_signaling = use_signal(String::new);
    let mut join_room_id = use_signal(String::new);
    let mut join_owner_id = use_signal(String::new);
    let mut join_link = use_signal(String::new);
    let mut connect_peer_id = use_signal(String::new);

    // Empty string means "system default" — resolved to `None` at
    // `start_audio` call time, which falls back to the host's default
    // device (and also falls back if a picked name later disappears, e.g.
    // a USB headset unplugged — see `corrente_audio::capture`/`playback`'s
    // `find_*_device`).
    let input_devices = use_signal(corrente_audio::capture::list_input_devices);
    let output_devices = use_signal(corrente_audio::playback::list_output_devices);
    let mut selected_input = use_signal(String::new);
    let mut selected_output = use_signal(String::new);

    let create_room = move |_| {
        if *busy.read() {
            tracing::warn!("Criar sala clicked while already busy, ignoring");
            return;
        }
        busy.set(true);
        tracing::info!("Criar sala clicked");
        spawn(async move {
            let server = match corrente_signal::LocalSignalingServer::bind("127.0.0.1:0").await {
                Ok(s) => s,
                Err(e) => {
                    tracing::error!(%e, "local signaling bind failed");
                    status.set(format!("failed to start local signaling: {e}"));
                    busy.set(false);
                    return;
                }
            };
            tracing::info!(addr = %server.local_addr, "local signaling server bound");
            match Session::create_room(server.local_addr).await {
                Ok(s) => {
                    let self_id = s.self_id();
                    let room_id = s.room().id;
                    tracing::info!(%self_id, %room_id, "room created");
                    invite_link.set(s.invite_link().map(str::to_string));
                    my_peer_id.set(Some(self_id.to_string()));
                    status.set("sala criada.".to_string());
                    let s = Arc::new(Mutex::new(s));
                    session.set(Some(s.clone()));
                    let input = selected_input.read().clone();
                    let output = selected_output.read().clone();
                    start_audio(
                        s.clone(),
                        (!input.is_empty()).then_some(input),
                        (!output.is_empty()).then_some(output),
                        audio_sending,
                        audio_receiving,
                    );
                    start_room_receiver(s, messages);
                }
                Err(e) => {
                    tracing::error!(error = %format!("{e:#}"), "create_room failed");
                    status.set(format!("failed to create room: {e:#}"));
                }
            }
            busy.set(false);
        });
    };

    let do_join = move |_| {
        if *busy.read() {
            tracing::warn!("Entrar clicked while already busy, ignoring");
            return;
        }
        busy.set(true);
        let signaling_str = join_signaling.read().clone();
        let room_str = join_room_id.read().clone();
        let owner_str = join_owner_id.read().clone();
        tracing::info!(
            signaling = %signaling_str,
            room = %room_str,
            owner = %owner_str,
            "Entrar clicked"
        );
        spawn(async move {
            let Ok(signaling_addr) = signaling_str.parse::<SocketAddr>() else {
                tracing::warn!(input = %signaling_str, "invalid signaling address");
                status.set("endereço de signaling inválido".to_string());
                busy.set(false);
                return;
            };
            let Some(room_id) = parse_room_id(&room_str) else {
                tracing::warn!(input = %room_str, "invalid room id");
                status.set("room id inválido (precisa de 64 hex chars)".to_string());
                busy.set(false);
                return;
            };
            let Some(owner_id) = parse_peer_id(&owner_str) else {
                tracing::warn!(input = %owner_str, "invalid owner id");
                status.set("owner id inválido (precisa de 64 hex chars)".to_string());
                busy.set(false);
                return;
            };
            let input = selected_input.read().clone();
            let output = selected_output.read().clone();
            attempt_join(
                signaling_addr,
                room_id,
                owner_id,
                session,
                messages,
                status,
                my_peer_id,
                has_peer_link,
                audio_sending,
                audio_receiving,
                (!input.is_empty()).then_some(input),
                (!output.is_empty()).then_some(output),
            )
            .await;
            busy.set(false);
        });
    };

    let do_join_link = move |_| {
        if *busy.read() {
            tracing::warn!("Entrar via link clicked while already busy, ignoring");
            return;
        }
        busy.set(true);
        let link_str = join_link.read().clone();
        tracing::info!(link = %link_str, "Entrar via link clicked");
        spawn(async move {
            let invitation = match Invitation::decode_link(link_str.trim()) {
                Ok(inv) => inv,
                Err(e) => {
                    tracing::warn!(error = %e, "invalid invite link");
                    status.set(format!("link de convite inválido: {e}"));
                    busy.set(false);
                    return;
                }
            };
            if let Err(e) = invitation.verify() {
                tracing::warn!(error = %e, "invite link failed signature check");
                status.set(format!("link de convite não verifica: {e}"));
                busy.set(false);
                return;
            }
            let input = selected_input.read().clone();
            let output = selected_output.read().clone();
            attempt_join(
                invitation.signaling,
                invitation.room,
                invitation.owner,
                session,
                messages,
                status,
                my_peer_id,
                has_peer_link,
                audio_sending,
                audio_receiving,
                (!input.is_empty()).then_some(input),
                (!output.is_empty()).then_some(output),
            )
            .await;
            busy.set(false);
        });
    };

    rsx! {
        // Default body margin plus the root filling 100vh is what caused
        // the extra whole-page scrollbar on top of the message list's own
        // — reset it so this div is the only thing that ever sizes the
        // page, and only the message list (below) scrolls.
        style { "html, body {{ margin: 0; padding: 0; height: 100%; overflow: hidden; }}" }
        div {
            style: "display: flex; flex-direction: column; height: 100vh; overflow: hidden; \
                     font-family: sans-serif;",

            // Top: room/device controls, sized to their own content — no
            // scrollbar of their own, so the message list below is the
            // only scrolling region in the window.
            div {
                style: "flex: 0 0 auto; padding: 0.5em;",

                h1 { style: "margin: 0 0 0.25em 0; font-size: 1.2em;", "corrente" }
                if !status.read().is_empty() {
                    p { style: "white-space: pre-line; margin: 0.25em 0;", "{status}" }
                }
                p {
                    style: "font-size: 0.85em; color: #666; margin: 0.25em 0;",
                    "Fone de ouvido obrigatório — sem cancelamento de eco (ver ADR 0006)."
                }

                div {
                    h3 { style: "margin: 0.5em 0 0.25em 0;", "Dispositivos de áudio" }
                    label {
                        "Entrada: "
                        select {
                            value: "{selected_input}",
                            onchange: move |evt| selected_input.set(evt.value()),
                            option { value: "", "Padrão do sistema" }
                            for name in input_devices.read().iter() {
                                option { value: "{name}", "{name}" }
                            }
                        }
                    }
                    br {}
                    label {
                        "Saída: "
                        select {
                            value: "{selected_output}",
                            onchange: move |evt| selected_output.set(evt.value()),
                            option { value: "", "Padrão do sistema" }
                            for name in output_devices.read().iter() {
                                option { value: "{name}", "{name}" }
                            }
                        }
                    }
                }

                if let Some(link) = invite_link.read().clone() {
                    div {
                        button {
                            onclick: move |_| copy_to_clipboard(&link),
                            "Copiar link de convite"
                        }
                    }
                }
                if let Some(id) = my_peer_id.read().clone() {
                    div {
                        button {
                            onclick: move |_| copy_to_clipboard(&id),
                            "Copiar meu ID"
                        }
                    }
                }

                if session.read().is_none() {
                    div {
                        button { disabled: "{busy}", onclick: create_room, "Criar sala" }
                    }
                    div {
                        h3 { style: "margin: 0.5em 0 0.25em 0;", "Entrar via link de convite" }
                        input {
                            style: "width: 90%;",
                            placeholder: "cole o link de convite aqui",
                            value: "{join_link}",
                            oninput: move |evt| join_link.set(evt.value()),
                        }
                        button { disabled: "{busy}", onclick: do_join_link, "Entrar" }
                    }
                    details {
                        summary { "Entrar manualmente (sem link)" }
                        input {
                            style: "width: 90%;",
                            placeholder: "endereço de signaling (ip:porta)",
                            value: "{join_signaling}",
                            oninput: move |evt| join_signaling.set(evt.value()),
                        }
                        input {
                            style: "width: 90%;",
                            placeholder: "room id (hex)",
                            value: "{join_room_id}",
                            oninput: move |evt| join_room_id.set(evt.value()),
                        }
                        input {
                            style: "width: 90%;",
                            placeholder: "owner id (hex)",
                            value: "{join_owner_id}",
                            oninput: move |evt| join_owner_id.set(evt.value()),
                        }
                        button { disabled: "{busy}", onclick: do_join, "Entrar" }
                    }
                }

                if session.read().is_some() {
                    div {
                        style: "display: flex; gap: 0.5em; margin: 0.5em 0; font-size: 0.85em;",
                        span {
                            style: format!(
                                "padding: 2px 8px; border-radius: 4px; color: white; background: {};",
                                if audio_sending() { "#2a2" } else { "#999" },
                            ),
                            "🎤 enviando"
                        }
                        span {
                            style: format!(
                                "padding: 2px 8px; border-radius: 4px; color: white; background: {};",
                                if audio_receiving() { "#2a2" } else { "#999" },
                            ),
                            "🔊 recebendo"
                        }
                    }
                    div {
                        h3 { style: "margin: 0.5em 0 0.25em 0;", "Conectar a peer" }
                        p {
                            style: "font-size: 0.85em; color: #666; margin: 0.25em 0;",
                            "Cole o ID que o outro lado te mandou; ambos precisam clicar Conectar "
                            "dentro de ~30s."
                        }
                        input {
                            style: "width: 90%;",
                            placeholder: "peer id (hex)",
                            value: "{connect_peer_id}",
                            oninput: move |evt| connect_peer_id.set(evt.value()),
                        }
                        button {
                            onclick: move |_| {
                                let Some(current) = session.read().clone() else { return; };
                                let Some(peer_id) = parse_peer_id(&connect_peer_id.read()) else {
                                    status.set("peer id inválido (precisa de 64 hex chars)".to_string());
                                    return;
                                };
                                spawn(async move {
                                    connect_peer(&current, peer_id, status, has_peer_link).await;
                                });
                            },
                            "Conectar"
                        }
                    }
                }
            }

            // The conversation. Only this list scrolls (flex:1 eats
            // whatever height the controls above don't use); the send box
            // below it stays pinned to the window's bottom edge.
            ul {
                style: "flex: 1 1 auto; overflow-y: auto; min-height: 0; margin: 0; \
                         padding: 0.5em; list-style: none; border-top: 1px solid #ccc;",
                for msg in messages.read().iter() {
                    li { style: "margin-bottom: 0.25em;", "{msg}" }
                }
            }
            if session.read().is_some() && !has_peer_link() {
                p {
                    style: "flex: 0 0 auto; margin: 0; padding: 0.25em 0.5em; \
                             font-size: 0.85em; color: #a00;",
                    "Nenhum peer conectado ainda — mensagens não seriam entregues."
                }
            }
            form {
                style: "flex: 0 0 auto; display: flex; gap: 0.25em; padding: 0.5em; \
                         border-top: 1px solid #ccc;",
                onsubmit: move |evt| {
                    evt.prevent_default();
                    let text = input.read().clone();
                    tracing::info!(text = %text, has_session = session.read().is_some(), "form submitted (send)");
                    if text.is_empty() {
                        tracing::warn!("send submitted with empty text, ignoring");
                        return;
                    }
                    if !has_peer_link() {
                        tracing::warn!("send attempted with no peer link registered, refusing");
                        status.set("nenhum peer conectado ainda — conecte antes de enviar".to_string());
                        return;
                    }
                    let current = session.read().clone();
                    spawn(async move {
                        let Some(current) = current else {
                            tracing::warn!("send attempted with no active session");
                            status.set("sem sessão ativa — crie ou entre numa sala primeiro".to_string());
                            return;
                        };
                        let result = {
                            let mut s = current.lock().await;
                            s.send_text(text.clone()).await
                        };
                        match result {
                            Ok(()) => {
                                tracing::info!("send_text ok");
                                refresh_log(&current, messages).await;
                            }
                            // Surfaced instead of swallowed: silently failing here is
                            // exactly what made a real send failure look like "nothing
                            // happened" during manual testing.
                            Err(e) => {
                                tracing::error!(error = %format!("{e:#}"), "send_text failed");
                                status.set(format!("falha ao enviar: {e:#}"));
                            }
                        }
                    });
                    input.set(String::new());
                },
                input {
                    style: "flex: 1 1 auto;",
                    value: "{input}",
                    oninput: move |evt| input.set(evt.value()),
                }
                button {
                    r#type: "submit",
                    disabled: "{!has_peer_link()}",
                    "Enviar"
                }
            }
        }
    }
}
