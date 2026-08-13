# SignalRouter, metered detection, real reachability, and voluntary relay in the UI

Status: approved, ready for implementation planning.
Date: 2026-08-13.

## Problem

`crates/net::connection` has four functions that each run their own private
loop over `Signaling::recv()`: `recv_offer` (via `establish_direct`),
`measure_rtt`, `request_relay`, and `serve_relay_requests`. Each filters out
message types it doesn't care about and silently drops them. This only works
today because the app never runs more than one of these concurrently against
the same `Signaling` instance. `serve_relay_requests`'s own doc comment flags
this as a known gap: a peer that both serves as a relay *and* independently
establishes its own connections needs a shared signaling message router, or
the two consumers race for the same inbound stream and starve each other —
the same deadlock shape fixed three times already in `crates/app` (session
lock, receive-loop lock, audio_mesh lock), just one layer down.

This was scoped up during design: making "volunteer as relay" a real UI
feature (the actual ask) also requires two things that don't exist as live,
wired behavior today, only as pure/tested-in-isolation logic:

- **Reachability classification** (`Public`/`Private`/`Unknown`): the
  `Classifier`/`SelfAddressBook` quorum model needs multiple independent
  peer observers, which a 2-3 person room never has. Resolved for now by
  running with **quorum = 1** — trusts the first observing peer. Weaker than
  the original design's threat model (a single lying observer isn't caught),
  but workable without any bootstrap/public-peer infrastructure, which
  doesn't exist before M4 (Freenet). Documented as technical debt to revisit
  once M4 provides a real peer population.
- **Metered-connection detection** (`LinkKind::Metered`/`Unmetered`,
  CLAUDE.md invariant 4 — relay must not run on a tariffed connection):
  no OS-level detection exists yet. Windows only for now (ADR 0012);
  implemented via the `windows` crate (Microsoft's official bindings,
  first Windows-specific dependency of this kind in the workspace) against
  Network List Manager's `INetworkCostManager`. Undetectable/error cases
  default to `Metered` — fail closed, never volunteer as relay by accident.

**Explicitly out of scope:** the client side of relay (`request_relay` —
*this* peer asking someone else for relay help when its own direct
connection fails) stays unwired. Picking a relay candidate needs a directory
of public peers outside the room, which is a bigger population problem than
the quorum-of-1 fix above and belongs with M4. `connect_to_peer` keeps
passing `relay_addr: None`.

## Architecture

Four pieces, in dependency order:

1. `SignalRouter` (`crates/net`)
2. Metered-connection detection (`crates/net`, Windows-real / other-OS stub)
3. Real reachability wiring, quorum = 1 (`crates/net` + `crates/app`)
4. Automatic voluntary relay in the UI (`crates/app`)

### 1. `SignalRouter`

`crates/net/src/signal_router.rs`. Owns the *only* `Signaling::recv()` loop
for a given `Signaling` instance, spawned once and living as long as the
session. Decodes every inbound `SignalMessage` and either handles it
directly or forwards it to a dedicated channel:

```rust
pub struct SignalRouter { /* private: Arc<dyn Signaling>, one mpsc receiver per category, each behind a Mutex */ }

impl SignalRouter {
    pub fn spawn(signaling: Arc<dyn Signaling>) -> Arc<Self>;
    pub async fn send(&self, to: PeerId, msg: SignalMessage) -> Result<(), SignalError>;

    pub async fn next_offer(&self) -> Option<(PeerId, SocketAddr, Duration, u64)>;
    pub async fn next_pong(&self) -> Option<(PeerId, u64)>;
    pub async fn next_relay_request(&self) -> Option<PeerId>;
    pub async fn next_relay_reply(&self) -> Option<(PeerId, RelayReply)>;
    pub async fn next_observed_address(&self) -> Option<(PeerId, SocketAddr)>;
    pub async fn next_dialback_request(&self) -> Option<(PeerId, SocketAddr)>;
    pub async fn next_dialback_result(&self) -> Option<(PeerId, DialBackOutcome)>;
}

pub enum RelayReply {
    Grant { relay_addr: SocketAddr, max_bytes: u64, max_duration: Duration },
    Denied { reason: String },
}
```

Dispatch rules inside the router's background task:

- `Ping { nonce }` → answered immediately with `Pong { nonce }` sent back to
  `from`, from within the router task itself. No consumer ever sees a
  `Ping` — this is a router-owned responsibility, not caller logic, which
  also simplifies `measure_rtt` (it no longer needs to interleave
  answering foreign pings with waiting for its own).
- `Pong { nonce }` → pushed to the pong channel as `(from, nonce)`;
  `measure_rtt` reads until it sees its own nonce, ignoring others (mirrors
  today's filtering, just fed from a channel instead of the raw stream).
- `HolePunchOffer { candidates, measured_rtt, nonce }` → pushed to the offer
  channel as `(from, first_candidate, measured_rtt, nonce)` (same
  "take the first candidate, skip empty" behavior `recv_offer` has today).
- `RelayAllocateRequest` → pushed to the relay-request channel as `from`.
- `RelayAllocateGrant`/`RelayAllocateDenied` → pushed to the relay-reply
  channel as `(from, RelayReply)`.
- `ObservedAddress { address }` → pushed to the observed-address channel.
- `DialBackRequest { address }` / `DialBackResult { outcome }` → pushed to
  their own channels.
- Decode failures: dropped silently, same as today (log at `debug`).

Each `next_*` method locks its `Mutex<UnboundedReceiver<_>>` and awaits the
next item — safe because in practice only one logical consumer ever polls a
given category at a time, matching how these are actually used.

`connection.rs`'s four functions change from taking `&impl Signaling` to
`&SignalRouter`:

- `recv_offer`/`establish_direct`/`establish`/`establish_with_upgrade` use
  `router.next_offer()` instead of their private loop.
- `measure_rtt` sends via `router.send`, loops `router.next_pong()`.
- `request_relay` sends via `router.send`, loops `router.next_relay_reply()`
  filtering by the expected candidate `PeerId`.
- `serve_relay_requests` loops `router.next_relay_request()` forever,
  replying via `router.send`.

`crates/app/src/session.rs`: `Session.signaling: Arc<LocalSignaling>` becomes
`Session.signaling: Arc<SignalRouter>`, constructed once in `connect()` right
after `LocalSignaling::connect` succeeds. `ConnectHandles` and every call
site that threads `&*handles.signaling` through keeps working unchanged in
shape (still one shared handle, same clone-out-before-network-call pattern
already established for the other deadlock fixes).

### 2. Metered-connection detection

`crates/net/src/metered.rs`:

```rust
pub fn current_link_kind() -> LinkKind; // relay.rs's existing enum
```

`#[cfg(windows)]`: queries `INetworkCostManager` (Network List Manager COM
API) via the `windows` crate for the current connection's cost. Any
`NLM_CONNECTIVITY`/cost value other than "unrestricted" maps to `Metered`.
Any COM/query failure also maps to `Metered` — fail closed.

`#[cfg(not(windows))]`: always returns `Metered`. Linux/macOS metered
detection is out of scope (ADR 0012: Windows first); this keeps the
invariant honest instead of silently assuming Unmetered on platforms where
we can't actually check.

New dependency: `windows` (official Microsoft crate). Documented in a new
ADR (0013) since CLAUDE.md's locked-decisions table doesn't cover
platform-API crates yet.

### 3. Real reachability, quorum = 1

`Session` gains a `reachability: Arc<Mutex<Classifier>>` (or equivalent) fed
by the router's `next_observed_address`/`next_dialback_*` streams, and after
each successful `connect_to_peer`, exchanges one `ObservedAddress` message
with the newly connected peer over the room socket's address. Classification
calls `SelfAddressBook::best_guess(1)` — quorum of one. This is real,
minimal, and explicitly not the originally-designed multi-observer trust
model; a comment at the call site says so and points at this spec.

### 4. Automatic voluntary relay in the UI

In `crates/app`, once a `Session` has at least one classification result:

- If `may_act_as_relay(reachability, metered::current_link_kind())` is
  true, spawn (if not already running) `relay_node::run_relay_node` on a
  dedicated UDP socket plus `serve_relay_requests` via the session's
  `SignalRouter`, tracked in `Arc<Mutex<Option<JoinHandle<()>>>>` so it
  starts at most once and can be checked/stopped.
- If eligibility later turns false (this session doesn't re-poll metered
  status continuously — checked at classification time only, since there's
  no OS change-notification wired up — that's a known limitation, not
  solved here), nothing currently un-volunteers mid-session. Acceptable for
  MVP: a Windows metered state flipping mid-call is a rare edge case, not a
  correctness bug (still bounded by relay's own byte/duration caps).
- UI: a badge next to the audio indicators, "🔁 relay ativo" / not shown
  when ineligible or not yet classified — same visual language as the audio
  send/receive indicators.

## Testing

- `signal_router.rs`: unit tests with a fake in-memory `Signaling` proving
  each message type lands in the right channel, `Ping` gets auto-answered
  without ever reaching a consumer, and two categories can be polled
  concurrently without one starving the other (the actual bug this fixes).
- `connection.rs`'s existing tests (`two_peers_connect_directly_via_signaling`,
  `measures_real_rtt_over_signaling_concurrently`,
  `request_relay_gets_a_grant_from_an_eligible_server`, etc.) get rewritten
  against `SignalRouter` instead of the raw `Signaling` — same assertions,
  proving the migration didn't change behavior.
- New test: a single `Signaling` instance driving `establish_with_upgrade`
  (an active connect) and `serve_relay_requests` concurrently, proving
  neither starves the other — this is the regression test for the actual
  gap this whole project closes.
- `metered.rs`: Windows-real query isn't testable in CI (needs a real OS
  network state), so the test surface is the classification/mapping logic
  fed a stubbed cost value, plus asserting the `#[cfg(not(windows))]` path
  always returns `Metered`.
- `relay` eligibility → auto-start: unit test on the decision logic
  (`may_act_as_relay` already covers the pure function; new test covers
  "spawn happens exactly once" via the `JoinHandle` guard).
- No new manual/live-test burden beyond what CLAUDE.md already tracks —
  this closes an architectural gap and adds a UI indicator, verified the
  same way audio/text sync were: `cargo test --workspace --all-features`,
  clippy, then a live two-instance smoke test confirming the relay badge
  lights up when expected.
