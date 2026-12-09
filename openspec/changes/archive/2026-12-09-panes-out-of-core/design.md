# Design: Panes out of the core

Shared design: `openspec/design/unified-bus.md` (B5, B6, B10, B11, B13, T1, T2, T7). This
change edits it where it says panes are the core's.

## Context

What exists (read at the base of this change):

- One process, the supervisor (`crates/tilrd/src/supervisor.rs`), serves `tilr.v1` clients,
  owns the pane table (`panes`, `starting`), the pipes to the pane processes, the host socket,
  the agent sockets, the clipboard store, files and execs, and hosts the broker
  (`supervisor.rs` declares `mod bus`). The core's bus methods run as closures on the
  supervisor's task (`bus/core/mod.rs`, `SupervisorHandle::ask`); `bus/core/panes.rs` (pane.*,
  pane.output, events) and `bus/core/profiles.rs` reach the pane table through it, and the
  supervisor calls back into them at five hooks and through `BusObserver`.
- Each pane is its own process (`tilrd pane`, `pane.rs`): it owns the pty, the shell and the
  screen model, applies the sandbox of its profile, and talks to the supervisor over its
  stdin and stdout (the pane link). A reload execs the supervisor in place: the pipes cross as
  descriptors, the pane table in `server-<pid>.state` (`supervisor-state 2`), then every pane
  process execs itself.
- The broker reserves `bus`, `pane`, `server`, `fs`, `exec`, `clipboard`
  (`tilr_bus::names::RESERVED_NAMESPACES`): such methods route to the native participant
  (`broker.rs` `resolve`), a `Hello` providing one is refused `reserved` (`transport.rs`), an
  event in one from a participant is dropped (`broker.rs` `on_event`); only the core sets an
  event's `scope`.
- Instances of `bus.toml` are spawned and supervised by the runner (`bus/runner.rs`). Before
  the server execs, the runner stops every instance and the successor starts them again
  (`Runner::stop_all`, called from `Supervisor::reload_armed` with the comment "Nor are the bus
  instances (until `bus-reload`)"); nothing of the broker crosses a reload (`bus/state.rs`).
- The authorizer checks pane rights for the core with `AuthzRequest::PaneCreate` and
  `PaneAccess` (T7), with the pane's creator as a fact; per-event authorization uses the
  event's scope `pane:<id>` and the core's knowledge of the creator.
- `PaneInfo.created_by` and `profile` are lost across a reload today (`bus/core/panes.rs`,
  module comment "Reload").

## Goals / Non-goals

Goals: the core (broker, rights, instances, core services, `tilr.v1` while it lives) has no
pane table, no pane process, no profile or sandbox code; panes are served by a participant
that can be absent or replaced; bus clients see the same `pane.*`; `tilr.v1` clients keep
working; panes keep surviving a reload of the server and the disconnect of their creator.

Non-goals: see the proposal.

## Decisions

### D1. A separate process, built into the same executable

The pane provider is a process of its own, `tilrd panes`, started by the runner as the
built-in instance `panes` (module `tilr-panes`, `connect = "fd"`). Its code is a crate,
`crates/tilr-panes` (built-in plugins are crates of the workspace, decision 2026-10-26), linked
into the `tilrd` executable behind the cargo feature `panes` (on by default), so one archive
still carries everything and an update replaces both at once. The pane processes stay
`tilrd pane`, now children of the pane provider; the pty ownership does not change.

The pane provider talks to the broker only through `tilr.bus.v1` with the Rust client of
`crates/tilr-bus` (descriptor 3, `TILR_BUS_FD`), as any instance does.

What the core and the pane provider both use (atomic private state files, the successor
check of a reload and `state-formats`, the shared clock, failpoints) moves into a small crate
both depend on; the core does not depend on `tilr-panes` except in `main.rs` for the
subcommand.

Alternatives:
- **A participant in the server's process** (own crate, connected to the broker over an
  in-process socket pair). Smaller by one step: the pane pipes cross a reload with the
  server's existing handover, no instance has to survive the exec. Rejected for now: the
  core's reload code would still carry the panes' descriptors (the core would know panes), a
  pane provider crash would be the server's, and the 2026-10-26 direction is a separate
  process; moving it out later is the same instance work as below.
- **A separate process that waits for the bus-reload change** to survive reloads: panes would
  end at every reload until then; contradicts "panes survive a reload as now".

### D2. Instances keep running across a reload of the server

The runner no longer stops instances before the exec. For each instance it hands over, in
`server-<pid>.state` (`supervisor-state 3`): name, pid, connection descriptor (left open
across the exec), the listening socket of a `socket` instance, state and restart counters.
Before the exec the broker answers calls in flight `unavailable` (as B13 says), ends open
streams, and sends every instance connection `ConnectionError{code: "reloading"}` without
closing it. The successor adopts the processes (same parent pid, so it still reaps them),
attaches each descriptor as a connection that must say `Hello` again and skips whatever the
instance wrote before that `Hello` (replies to calls already answered `unavailable`). The
instance, told `reloading`, sends its `Hello` again at once (the bytes wait in the socket
buffer during the exec) and subscribes again after `HelloAck`. Its identity is unchanged
(the descriptor is the identity); its token is minted again; rights are read from `bus.toml`
again.

An instance that does not understand `reloading` treats it as the end of its connection and
exits; it is restarted with backoff, which is today's behaviour for every instance. The Rust
client (`ConnectOptions::resume_on_reload`) resumes; the Deno and Python SDKs keep
restarting until they learn it (not needed here).

This is simpler than B13's full handover (subscriptions and pending state serialised): the
instance redoes what it did on start. B13 is amended accordingly; tokens, revocations and
renewal times remain the bus-reload change's.

Alternative: B13 as written (broker state serialised, no new `Hello`): larger, and the
subscriptions of the pane provider are none anyway.

### D3. The pane provider reloads itself after the server

The pane provider keeps the supervisor's reload machinery for itself. When its connection
is told `reloading`, it checks the executable on disk (`state-formats`, the successor check)
and, if it can, execs it in place with its bus descriptor, the pipes to the pane processes and
`panes-<pid>.state` (`panes-state 1`: the pane table with `created_by`, `profile`,
`sandboxed`); it then says `Hello` and asks every pane process to reload, as the supervisor
does today. If the check fails it says `Hello` with the old code and logs why. So an update
(`server.update`, `tilr update`, `SIGUSR1`) still reaches every pane process, and `created_by`
and `profile` now survive a reload.

A crash of the pane provider ends its panes (their links close), as a crash of the server
does today; the runner starts it again empty. A crash of the server ends the pane provider
(its connection closes and it exits), as today.

### D4. Who provides a namespace: `[namespaces]`

`bus.toml` gets a table `[namespaces]`, `<namespace> = "<participant>"` (an instance name, or
an identity `token:<name>` or `owner`). Default without the table: `pane = "panes"`. The
reserved namespaces stay `bus`, `server`, `fs`, `exec`, `clipboard`. For a held namespace:

- only connections of the named participant may provide its methods; another `Hello`
  providing one is refused `ConnectionError{code: "reserved"}` naming the holder;
- only the holder (and `tilrd`) may emit events in it, and only they may set `Event.scope`;
- a call without a target goes to the holder; with none connected, `unavailable`
  `no provider of <method> is connected` (B11's wording; the method is known from the
  configuration, so it is never `not_found` for that reason);
- the built-in instance `panes` exists only while `pane` is held by `panes`; holding `pane`
  by another participant leaves it out.

The core reads the table; it does not know what `pane` means.

Alternatives: first live provider wins, a second is refused `conflict` (a race at start
decides who serves the panes); rights only (`provide = ["pane.*"]`) with round-robin between
two providers (two pane tables answering in turn). Both rejected.

### D5. Pane rights: `bus.authorize` and `Event.scope_owner`

The rights stay in the core's authorizer: the token's `pane` key, `pane_profile`,
`pane_override`, `pane_access` and the facts of T7. The pane provider cannot see tokens, so
it asks:

- `bus.authorize {call_id, request}` (core method; `request` is `pane_create {profile,
  overrides}` or `pane_access {pane_id, creator}`) answers `{}` or `denied` with the reason.
  `call_id` is the id of a call the broker routed to the asking connection and has not
  answered yet: the broker decides it with that call's principal, per-call credential and
  method, as the core does now. A `call_id` not pending on the asker is `not_found`. Allowed
  only to the holder of the call's namespace. Decisions are cached as R7 says.
- `Event.scope_owner` (new field) names the identity that owns the scoped resource (the
  pane's creator). The broker uses it as `pane_creator` when it authorizes each delivery;
  it keeps both only from the holder or `tilrd`.

Cost: one round trip on the server's Unix socket pair per call that needs it; the provider
asks once per call, the broker's cache answers repeated ones.

Alternatives: the broker puts a summary of the caller's pane rights into the `Call` (loses
the token's attenuation checks); the broker forwards the caller's credential to the provider
(a bearer leaves the broker). Both rejected.

### D6. `tilr.v1` forwarding

The core keeps serving `tilr.v1`'s connections, Hello, liveness and the non-pane messages
(files, exec, clipboard upload, host events, agent streams). For each greeted `tilr.v1` client
it opens one bus connection in process, identity `owner` (every `tilr.v1` client is the owner),
`client_id` = the client's, and translates (T2, read backwards):

| `tilr.v1` | bus |
|---|---|
| `CreatePane` | `pane.create` (`request_id` kept for the answer) → `PaneCreated` or `Error` |
| `ClosePane` | `pane.close` |
| `ListPanes`; the pushed `PaneList` | `pane.list`; subscription `pane.created`, `pane.changed`, `pane.exited` → `pane.list` → `PaneList` |
| `Subscribe` / `Unsubscribe` | open / cancel `pane.output`; chunks → `Frame` (the frame bytes re-tagged, not re-encoded); `End` → `PaneExited` |
| `KeyInput`, `MouseInput`, `Paste`, `RawInput`, `Scroll`, `ClearPane`, `Resize` | `pane.input` / `pane.resize`, same `seq`, `input_seq`; reply → `InputAck` |
| `FinalizeInput`; `HelloAck.applied_input` | `pane.input_finalize`; `pane.applied` |
| `ClipboardWrite`, `HostEvent`, `StreamOpen` to a client | sent by the core's services to the clients whose forwarding watches the pane |

Pane messages of a client wait (bounded per client as today's pending Hello) until the
holder of `pane` is up; when it is not configured to run, or its start failed, they are
answered `Error` with the bus refusal. The forwarding table (which client watches which
pane) is what host events, agent streams and copies use to reach `tilr.v1` clients. All of
this is one module, deleted with `tilr.v1`.

### D7. Pane-adjacent core services

Host events (`tilr open`, `tilr edit`, the clipboard shims' notice), the SSH agent sockets and
the clipboard store stay core services; they serve `tilr.v1` clients only today, and their bus
form (calls to one connection) is a later change. The pane provider puts their variables into
every pane's environment: the runner gives the built-in instance the pane variables of the
core (host socket, server, clipboard directory and limits, shim directory, agent directory) in
one private file named by `TILR_PANES_ENV`. The agent socket of a pane is made by the core at
`<agent dir>/<pane id>.sock` when it learns of the pane (`pane.created`, or `pane.list` after a
start or reload) and removed at `pane.exited`; a program that asks for the agent before that
finds no agent, as with no client attached.

A copy made in a pane (OSC 52) reaches the pane provider over the pane link; it hands it to the
store with `clipboard.offer {pane_id, creator, mime, total_size, data, last}` (chunked as
`clipboard.put`, allowed only to the holder of `pane`), which answers the `transfer_id`. The
core emits `pane.copied` with scope `pane:<id>` and owner `creator`, and sends `ClipboardWrite`
to the `tilr.v1` watchers. A copy from the clipboard shims arrives at the core directly; it
reads the pane's creator with `pane.list` as `tilrd`.

### D8. Metrics

The pane families (`tilrd_panes`, `tilrd_pane_frames_total`, `..._frame_bytes_total`,
`..._frames_sent_total`, `..._frames_skipped_total`, `..._input_total`,
`..._input_bytes_total`) keep their names. The pane provider provides `metrics.text` (the
Prometheus text of its families); `/metrics` appends the text of every instance that provides
`metrics.text`. `tilrd_clients` and the routing histograms stay the core's.

### D9. Start and readiness

The built-in instance starts with the server, before its listeners take clients. A `tilr.v1`
client that connects before the pane provider said `Hello` is held by D6's wait, not refused,
so the existing tests that create a pane right after start stay deterministic without
sleeps. A bus client gets `unavailable` until then, as for any provider that is starting.

## Size

| part | moved lines | new or changed lines |
|---|---|---|
| shared crate (state files, reload check, clock, failpoints) | ~600 | ~150 |
| `tilr-panes`: pane process, pty, profiles, sandbox, title, link | ~5500 | ~200 |
| `tilr-panes`: pane host (from `supervisor.rs`) and `pane.*` on the Rust client (from `bus/core/panes.rs`, `profiles.rs`) | ~3500 | ~1500 |
| broker: `[namespaces]`, `bus.authorize`, `scope_owner`, built-in instance | - | ~700 |
| instances across a reload; pane provider's own reload | ~400 | ~900 |
| `tilr.v1` forwarding; supervisor without panes; `clipboard.offer`; agent sockets by event | - | ~1500 (and ~2000 removed) |
| tests, README, design, specs | - | ~1200 |

About 6-7 k lines added, 6-7 k removed (most of it moves), seven steps (tasks.md).

## Risks / Trade-offs

- **The forwarding adds a hop for `tilr.v1`**: input and frames cross one more Unix socket
  pair. The frame is not re-encoded, only re-tagged; the input path is one envelope each way.
  Watch `tilrd_route_input_seconds` in the reload and input tests.
- **Two lag rules in series** (`pane.output`'s latest-wins and the `tilr.v1` outbox): the
  forwarding grants `pane.output` credit as its `tilr.v1` outbox drains, so the lag is decided
  once, in the pane provider.
- **Readiness**: a slow pane provider start delays `tilr.v1` pane messages (bounded by the
  instance's 30 s `Hello` limit).
- **Agent socket race** (D7): a program that asks for the SSH agent within the first
  milliseconds of a pane may find none.
- **A pane provider crash ends every shell**, as a server crash does today; the provider is a
  smaller process with no client sockets.
- **Overlap with the pane rights change** in flight: it lands first; its checks move into
  the pane provider behind `bus.authorize` without changing their decisions.
- **Overlap with the bus-reload change**: D2 and D3 take "instances across a reload" and
  "creator, profile and sandbox across a reload" from it; it keeps tokens, revocations,
  renewal times, `internal.proto` and the refusal from a pre-bus build.

## Migration

- A reload from a build before this change is refused (`supervisor-state 3`, `panes-state 1`
  not read by the old build, and the old `supervisor-state 2` not read by the new one); the
  update asks for a restart, as the move to the bus build already does (M3).
- `bus.toml` files without `[namespaces]` or `[instances.panes]` get the built-in pane provider;
  nothing to edit.
- Bus clients: nothing changes; `bus.methods` lists the pane methods under `instance:panes`.

## Open Questions

See the owner decisions asked for this change: process model (D1), instance resume (D2),
namespace holder (D4), pane rights (D5), pane-adjacent services (D7), panes on by default
(D1, D9).
