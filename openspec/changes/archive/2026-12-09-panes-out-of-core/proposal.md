# Proposal: Panes out of the core

## Why

Owner's decision of 2026-12-09: the bus is only the connection between components, and tilrd's
core knows no application logic. Panes (terminals) are one pluggable component on the bus: it
can be left out or replaced by another implementation. Until now the core serves `pane.*`
itself as the native participant `tilrd` and reserves the namespace `pane`
(`openspec/design/unified-bus.md` B5, T1). This change returns to the direction of 2026-10-26
(terminals in a separate process `tilr-panes`, tilrd a minimal supervisor of components) and
withdraws the non-goal "Moving panes into a separate `tilr-panes` component".

## What Changes

- A new crate `crates/tilr-panes` holds everything about panes: the pane table and the link to
  the pane processes, `pane.*` methods, `pane.output`, the pane events, launch profiles, the
  sandbox of a pane, the pane process itself. It runs as `tilrd panes`, a bus participant like
  any other, built into the same executable.
- The server starts it as the built-in instance `panes` (module `tilr-panes`), present without
  a `bus.toml`; `[instances.panes] autostart = false` runs the server without panes.
- The namespace `pane` is no longer reserved for `tilrd`. A new `bus.toml` table
  `[namespaces]` names the one participant that holds a namespace (default `pane = "panes"`):
  only it may provide methods and emit events in it; another `Hello` providing one is refused
  `reserved`. A call of a held namespace while its holder is not connected is `unavailable`
  (`no provider of pane.create is connected`).
- Method names and payloads of `pane.*`, `pane.output` and the pane events do not change:
  bus clients are not rewritten.
- Pane rights stay in the core's authorizer (rights vocabulary of the tokens): the pane
  provider asks for a decision on the call it is handling with `bus.authorize`, and sets the
  scope of its events with the pane's creator (`Event.scope_owner`).
- While `tilr.v1` is served, its pane messages are forwarded: the core opens one bus
  connection per `tilr.v1` client (identity `owner`, the client's `client_id`) and translates
  the messages to `pane.*` calls and streams and back. The forwarding goes with `tilr.v1`.
- Instances keep running across a reload of the server: their connections cross the exec,
  each instance is told `reloading` and says `Hello` again on the same connection. The pane
  provider then reloads itself into the executable on disk with its panes, their creators,
  profiles and sandbox flags (state file `panes-state 1`).
- Host events, SSH agent sockets and the shared clipboard stay core services, reached by
  `tilr.v1` clients through the forwarding; a copy made in a pane (OSC 52) is handed to the
  clipboard store with `clipboard.offer`.
- README "Panes" and "The bus", `openspec/design/unified-bus.md` (B5, B6, B10, B13, T1, the
  non-goal) and `openspec/ROADMAP.md` describe the new scheme.

## Capabilities

### Modified Capabilities
- `bus-terminal`: the pane methods are provided by the pane provider, not by `tilrd`; calls
  without a pane provider are refused; another participant may provide the panes; `tilr.v1`
  pane messages are forwarded to the pane provider.
- `component-bus`: `pane` released from the reserved namespaces; `[namespaces]` holders;
  the built-in instance `panes`; instances keep running across a reload of the server.
- `bus-acl`: emitting in a held namespace; the pane provider's authorization through the core.
- `reload`: the pane provider, not the core, carries the panes over a reload.
- `metrics`: the pane families come from the pane provider's `metrics.text`.

## Non-goals

- Host events and SSH agent forwarding for bus clients (`host.open`, `ssh_agent.*`): still
  the change for calls to one connection; it will route through the pane provider's watchers.
- Moving host events, the agent sockets or the clipboard store into the pane provider.
- Sandboxing the pane provider itself; running it on another machine.
- Handing the broker's state (subscriptions, tokens, renewal times) over a reload: an instance
  says `Hello` and subscribes again; the rest stays with the change for bus reload.
- Removing `tilr.v1`.

## Impact

- Code: new crates `crates/tilr-panes` and a small shared crate for what the core and the pane
  provider both use (state files, reload check, clock, failpoints); `crates/tilrd/src/{pane,pty,
  profile,title,link,shell}.rs`, `sandbox/`, `bus/core/{panes,profiles,pane_rights}.rs` and the
  pane half of `supervisor.rs` move out of the core; the broker, transport, runner, config and
  acl gain the namespace holder, `bus.authorize`, `Event.scope_owner` and instance resume; the
  `tilr.v1` forwarding is new in the core; `crates/tilr-bus` gains `scope_owner`, the
  `reloading` code and resume in the Rust client.
- Protocol: `tilr.bus.v1` version 1 (before the first public release): envelope fields
  `Event.scope_owner` and `Call.caller` (`CallerInfo`, with the `tilr.v1` client's `address`),
  one connection-error code (`reloading`), core methods `bus.authorize` and
  `clipboard.offer`, the core event `bus.connection_ended {connection_id, superseded_by}`, and
  `AppliedRequest.pane_ids` (empty: as before). All additive; no feature flag. `tilr.v1`
  unchanged on the wire.
- Reload: `supervisor-state 3` (instances, no panes), new `panes-state 1`; a reload from a
  build before this change into one with it is refused by `state-formats` and needs a restart,
  as the move to the bus build already does.
- Tests: every existing pane test runs through the pane provider (bus tests directly, `tilr.v1`
  tests through the forwarding); new tests for a server without panes, a third-party pane
  provider, a forged pane provider, instances across a reload, and panes across a reload with
  their creators.
