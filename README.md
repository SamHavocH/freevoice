# corrente

[![CI](https://github.com/SamHavocH/freevoice/actions/workflows/ci.yml/badge.svg)](https://github.com/SamHavocH/freevoice/actions/workflows/ci.yml)

Peer-to-peer group voice chat with no backend of its own. Audio and messages travel
directly between machines; there is no server that holds the conversation.

Written in Rust as a five-crate workspace. 85 automated tests, CI on Windows and Linux,
and twelve architecture decision records in [`docs/adr/`](docs/adr/).

> The GitHub repository is named `freevoice`; the project and its crates are named
> `corrente`.

## The idea: asymmetric relay

Pure peer-to-peer breaks on real networks. Two peers behind symmetric NAT cannot hole
punch to each other, and the usual fix is a relay server — which reintroduces the
infrastructure the design was trying to avoid.

corrente pushes the relay into the peer network, but **asymmetrically**:

- A peer classified as publicly reachable may forward traffic for others.
- A peer behind hostile NAT is **never** asked to relay, because structurally it cannot.

Peers with good networks pay a little so the network works for peers with bad ones. The
cost falls where the capacity already is, and the mesh needs no operator.

```mermaid
flowchart LR
    A[Peer A<br/>symmetric NAT] -. hole punch fails .-x B[Peer B<br/>symmetric NAT]
    A -->|relayed| R[Peer R<br/>publicly reachable]
    R -->|relayed| B
    A -.->|retries direct<br/>in background| B
```

A session starts relayed so the room is usable immediately, then upgrades to a direct
path as soon as hole punching succeeds and closes the relay allocation. Text falls back
to relay; live audio does not — relaying audio costs latency on every 20 ms frame, not
once, so a relayed peer gets chat but not real-time voice in the MVP.

## Status

This is a work in progress, and the table below is deliberately blunt about what has
actually been run versus what only compiles.

| Milestone | State | What is real |
| --- | --- | --- |
| M0 — skeleton | done | Workspace, 5 crates, CI, cargo-deny, 12 ADRs, signed append-only log |
| M1 — connectivity | mostly done | NAT classification, hole punching, relay allocation and a live relay node, all tested against a simulated NAT over real UDP sockets |
| M2 — 1:1 audio | mostly done | Opus, VAD, `cpal` capture/playback. **Audio confirmed audible live** between two instances |
| M3 — rooms and messages | mostly done | Signed room log, invitations, reorder buffer, 3-peer audio mesh, text confirmed live |
| M4 — Freenet signaling | not started | — |

### Known gaps

Stated here rather than discovered later:

- **Never validated across two physical machines behind different NATs.** Everything so
  far ran on loopback or against an in-process simulated NAT. Only a human with two
  machines closes this.
- **`webrtc-rs` is decided but not yet used.** M1 deliberately built the raw UDP data
  path first; DTLS-SRTP for media belongs to M2/M3. See [ADR 0005](docs/adr/0005-transporte-webrtc-rs.md).
- **No shared signaling router.** Each function runs its own private loop over
  `signaling.recv()`, which only works while one thing consumes that channel at a time.
  A peer that both serves as relay and establishes its own connections needs a shared
  router that does not exist yet.
- **Inbound audio is not truly mixed.** Frames are decoded and forwarded one at a time;
  without a jitter buffer, `mixer::mix` is effectively passthrough. Today it is "whoever
  arrives first in this tick is heard".
- **Echo cancellation is deliberately absent.** The MVP assumes headphones and warns in
  the UI. `audio::aec` ships a no-op implementation behind a trait so a real AEC can drop
  in without touching the pipeline.

## Architecture

```
crates/
├── core/     types, identity, signed append-only log, rooms, invitations
│             no I/O, no tokio — pure logic, testable without a network
├── net/      NAT identification, reachability probing, hole punching,
│             relay allocation and forwarding, room sessions, audio mesh
├── signal/   Signaling trait + implementations; nothing outside this crate
│             knows which implementation is active
├── audio/    cpal capture/playback, Opus codec, VAD, mixing, AEC slot
└── app/      Dioxus desktop UI and the binary that wires it together
```

`core` is forbidden from depending on `tokio` or anything doing I/O. That constraint is
what makes room membership, message validation and invitation signatures testable
without sockets — and it is why `core` carries 31 of the 85 tests.

Room membership is fully reconstructible by replaying the log. There is no parallel state
to drift out of sync.

## Security invariants

These hold from the first commit and are enforced in `net::relay`:

1. **No amplification.** A relay never emits more bytes than it received for that
   allocation. Every allocation requires a handshake proving the requester actually
   receives at the address it claims.
2. **The relay is never chosen from inside the room.** Selection is random among known
   public peers, uncorrelated with the conversation's participants.
3. **Bounded reservations.** Byte and duration ceilings per allocation. It expires on
   its own.
4. **No relaying on metered connections**, even if the user opted in to being a relay.
5. **Only peers the probe classified as publicly reachable may relay.** A peer that
   failed classification is never called on.
6. **No `unwrap`/`expect` outside tests and `main`.**

Invariants 1 through 3 exist because an open relay is an amplification vector; invariant 2
exists because a relay chosen from within the room learns who is talking to whom.

## Technology decisions

Every choice below is recorded as an ADR with its context and consequences.

| Area | Decision | Why not the obvious alternative |
| --- | --- | --- |
| [Language](docs/adr/0001-linguagem-rust.md) | Rust, 2021 edition, multi-crate workspace | Real-time audio with no GC pauses, and memory safety on code that parses hostile packets |
| [License](docs/adr/0002-licenciamento-lgpl.md) | LGPL-3.0-only | — |
| [Async runtime](docs/adr/0003-runtime-tokio.md) | tokio | The transport stack requires it anyway |
| [UI](docs/adr/0004-ui-dioxus-desktop.md) | Dioxus desktop, system webview | Electron explicitly banned — bundling a browser for a voice client is not a trade worth making |
| [Media transport](docs/adr/0005-transporte-webrtc-rs.md) | webrtc-rs | Reuses a tested ICE/DTLS-SRTP stack instead of reimplementing transport crypto handshakes |
| [Audio codec](docs/adr/0006-codec-opus.md) | Opus via audiopus | — |
| [Capture](docs/adr/0007-captura-cpal.md) | cpal | WASAPI on Windows with no extra dependency |
| [Serialization](docs/adr/0008-serializacao-cbor.md) | CBOR via ciborium | Compact binary framing; JSON costs bytes on every frame |
| [Cryptography](docs/adr/0009-criptografia-dalek.md) | ed25519-dalek / x25519-dalek + AES-256-GCM | — |
| [Errors](docs/adr/0010-erros-thiserror-anyhow.md) | thiserror in libraries, anyhow in binaries | Callers can match on library errors; binaries only need context |
| [Logging](docs/adr/0011-logs-tracing.md) | tracing | — |
| [Target platform](docs/adr/0012-plataforma-windows-primeiro.md) | Windows first (MSVC), Linux second, macOS out | — |

The ADRs are written in Portuguese.

## Scope

**In the MVP:** room text chat, group audio up to 8 peers over a mesh with VAD, invite by
link, hole punching, and voluntary asymmetric relay.

**Deliberately out** — not implemented, and not stubbed either: video, screen sharing,
private rooms and content encryption, moderation and invite trees, mobile, macOS, and any
Freenet integration before M4.

Running over the [Freenet](https://freenet.org/) network is the long-term goal. The MVP
does not depend on it: signaling sits behind a `Signaling` trait with a local WebSocket
implementation for development, so the Freenet implementation is an addition rather than
a rewrite.

## Building

Requires a stable Rust toolchain. On Windows, MSVC Build Tools 2022 with the "Desktop
development with C++" workload — without it there is no linker.

```bash
cargo test --workspace --all-features
cargo clippy --all-targets --all-features -- -D warnings
cargo run -p corrente-app
```

Linux additionally needs:

```bash
sudo apt-get install -y libasound2-dev libopus-dev \
  libgtk-3-dev libwebkit2gtk-4.1-dev librsvg2-dev libxdo-dev
```

## Testing approach

Integration tests are worth more than unit tests here, because the risk lives in the
network rather than in pure logic. `crates/net/tests/nat_holepunch.rs` runs a simulated
NAT — both full-cone and symmetric — over real UDP sockets on loopback, and asserts both
the case that should connect directly and the case that must not.

The transport code is generic over a `Datagram` trait specifically so it can be tested
against that simulated NAT without production code knowing it is being tested.

What automated tests could not catch was found by running two real instances: three
separate deadlocks where a lock was held across a blocking `recv_from`, and an
`0.0.0.0:0` wildcard address being advertised verbatim to a peer. Each needed two live
processes to reproduce.

## License

LGPL-3.0-only. See [LICENSE](LICENSE) and [NOTICE](NOTICE).
