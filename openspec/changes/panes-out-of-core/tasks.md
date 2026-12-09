# Tasks

Design: `design.md` (D1-D9). Every step builds, passes `cargo fmt`, both clippy runs and the
whole `cargo nextest run --workspace --features tilrd/failpoints --locked` on its own; the
existing pane tests stay green at each step.

## 1. Shared crate and the pane crate (moves only)

- [x] 1.1 New crate for what the core and the pane provider share: atomic private state files and `take_file`, the successor check and `state-formats` printing, the shared clock (`time.rs`), failpoints (`fail.rs`); `tilrd` uses it; no behaviour change
- [x] 1.2 New crate `crates/tilr-panes` with the pane process and what only it and the pane table use: `pane.rs`, `pty.rs`, `link.rs`, `title.rs`, `shell.rs`, `profile.rs`, `sandbox/`; `tilrd pane` dispatches into it; the pane-process, profile and sandbox unit tests move with the code; verify `panes::*`, `profiles::*`, `sandbox::*`, `reload::*` green unchanged

## 2. Broker: namespace holders and pane rights for a provider

- [x] 2.1 `tilr-bus`: `RESERVED_NAMESPACES` without `pane`; `Event.scope_owner`; connection-error code `reloading`; `bus.authorize` and `clipboard.offer` schemas
- [x] 2.2 `bus.toml` `[namespaces]` (config, validation, reload_config diff); routing, `Hello` refusal naming the holder, holder-only emit and scope, `unavailable` while the holder is away; until step 5 the default holds nothing and `pane` stays the core's; verify `bus::a_held_namespace_is_provided_by_its_holder_only`, `bus_acl::only_the_holder_emits_in_a_held_namespace`
- [x] 2.3 `bus.authorize {call_id, request}` on the broker's pending calls, decided by the existing pane rights; per-event authorization with `scope_owner`; verify `bus_acl::the_pane_provider_asks_for_the_callers_pane_rights` (test instance as holder), `bus_acl::a_pane_event_reaches_only_who_may_access_the_pane`

## 3. Instances across a reload of the server

- [x] 3.1 Runner: no stop before the exec; `supervisor-state 3` carries each instance (name, pid, connection and listener descriptors, state, restarts); the successor adopts the processes; `state-formats` prints `supervisor-state 3`
- [x] 3.2 Broker and transport: `ConnectionError{reloading}` before the exec, the inherited descriptor attached as a connection that must say `Hello` again, envelopes before it skipped, the same identity, a new token
- [x] 3.3 Rust client: `ConnectOptions::resume_on_reload` (new `Hello`, subscriptions again); the Rust test instance uses it; verify `bus::an_instance_keeps_its_process_across_a_reload_of_the_server`, `bus::an_instance_that_exits_on_reloading_is_restarted`, every `bus::*` reload test

## 4. The pane provider

- [x] 4.1 `tilr-panes`: the pane host taken from `supervisor.rs` (pane table, starting panes, pane link, frames, input acknowledgements, viewers, close, exits) as its own actor; `tilrd panes` connects with the Rust client and provides `pane.*` and `pane.output`, emits the pane events (handlers taken from `bus/core/panes.rs` and `profiles.rs`, pane rights through `bus.authorize`); pane environment from `TILR_PANES_ENV`; OSC 52 copies through `clipboard.offer`; `metrics.text`
- [x] 4.2 Its own reload (D3): told `reloading`, check, exec with fd 3, pane pipes and `panes-state 1` (`created_by`, `profile`, `sandboxed`), `Hello` again, pane processes reloaded
- [x] 4.3 Run against it with `[namespaces] pane = "panes"` and the instance configured by hand: the bus pane tests (`bus_terminal::*` pane cases, `profiles::*` on the bus, the pane rights tests) pass against it while `tilr.v1` still uses the core's panes
  - The harness configured it with `BusOptions::pane_provider`, or for every server whose `bus.toml` has no `[namespaces]` with `TILR_TEST_PANE_PROVIDER=1` (both removed with 5.1: the provider is the default): `bus_terminal`, `profiles`, `bus_acl` then pass but for what step 5 changes (a `tilr.v1` client does not see the provider's panes; events come `from` `instance:panes` and `bus.methods` lists it as the provider; the instance `panes` in listings and the audit of `pane.*` emits; `clipboard.offer` and the pane environment are the core's in 5.1/5.2) and the macOS exec baseline
  - In the default run: `bus_terminal::pane_provider::the_pane_provider_serves_the_panes_and_their_events`, `reload::pane_provider::a_pane_keeps_its_creator_and_profile_across_a_reload_of_the_pane_provider`, `reload::pane_provider::a_pane_provider_whose_successor_fails_its_check_keeps_its_panes`

## 5. The switch

- [x] 5.1 Default holder `pane = "panes"` and the built-in instance `panes` (module `tilr-panes`, rights to provide and emit `pane.*`, call `bus.authorize` and `clipboard.offer`); started before the listeners take clients
  - Done: `[namespaces] pane = "panes"` brings the built-in instance (`bus/config.rs`, `builtin_panes_rights`; `[instances.panes]` may name no module, so `autostart = false` turns it off); the runner writes `panes-env-<pid>` for the holder of `pane` (`TILR_PANES_ENV`, with `TILR_PANES_AGENT_DIR` when the agent is on) and runs a built-in instance without a configuration directory; `bus.methods` leaves out tilrd's methods of a held namespace; the sandbox leftovers are removed by the provider for its panes, by the core only while `pane` is the core's. The default holder (`PANES_HOLD_PANE_BY_DEFAULT` in `bus/config.rs`) is on; an instance a reload finds before its `Hello` is held once it says it, not stopped
- [x] 5.2 `tilr.v1` forwarding (D6) in one module of the core: a bus connection per greeted client, the translation table, pane messages held until the holder is up, the forwarding table for host events, agent streams and copies; agent sockets made on `pane.created` and removed on `pane.exited` (D7); `clipboard.offer` and `pane.copied` from the core
  - Done: `clipboard.offer` in the core (`bus/core/clipboard.rs`: the holder of `pane` alone, `pane.copied` owned by the creator, `clipboard.get` checks access with it). The forwarding module (`bus/forward.rs`): answers in the client's order (held back only by input, resizes and `Subscribe` of a running pane, per pane, and by `CreatePane`/`ClosePane`), `Ping` an ordered barrier, calls in the holder's reload window retried, `pane.output` opened again when the holder comes back; the `HelloAck`'s applied input from `pane.applied {pane_ids}` of every pane; `CallerInfo.address` the client's; a superseded client's session handed on (`bus.connection_ended.superseded_by`); agent sockets by event
- [x] 5.3 Delete the pane half of `supervisor.rs`, `bus/core/{panes,profiles,pane_rights}.rs`, the pane hooks and `BusObserver`; `tilr-panes` behind the feature `panes` of `tilrd` (default on), which the core needs only for the subcommands; `/metrics` appends `metrics.text` of the instances (D8)
  - Before the deletion: a refused `bus.toml` starts the built-in instance `panes` with its defaults (the rest of the file ignored, the refusal logged); the server waits for its `Hello` (at most the Hello limit of an instance) before its listeners take clients (D9), so the test harnesses wait for nothing after start
  - Done: the supervisor keeps no panes (a state that names panes of the core has their pipes closed); a `tilr.v1` client's pane messages always go through its forwarding; `/metrics` has no pane families of the core, the pane processes' CPU and memory stay; the unit tests of the deleted code are in `tilr-panes` (`provider::serve::tests`). What the core and the provider share of a pane's surroundings (variable names, `TILR_PANES_ENV`, `MAX_PACKET`, `set_cloexec`) is `tilrd-common::pane_env`. Without the feature `panes`: no `tilrd pane`/`tilrd panes`, no built-in instance (`pane` stays held by `panes`, its calls `unavailable`), no shell wrappers, `server.info` without `sandbox`
- [x] 5.4 Verify every existing test green (`panes::*`, `reconnect::*`, `reload::*`, `input_delivery::*`, `scroll::*`, `clipboard::*`, `agent::*`, `metrics::*`, `bus_terminal::*`, `bus_acl::*`, `profiles::*`, `sandbox::*`, `local::*`); new `bus_terminal::the_pane_methods_are_provided_by_the_pane_provider`, `bus_terminal::without_a_pane_provider_pane_calls_are_refused`, `bus_terminal::another_participant_provides_the_panes`, `bus_terminal::a_pane_of_tilr_v1_is_served_by_the_pane_provider`, `bus::the_built_in_pane_provider_runs_without_bus_toml`, `reload::the_pane_provider_reloads_after_the_server`, `reload::failpoints::a_pane_provider_whose_successor_fails_its_check_keeps_its_panes`, `reload::a_pane_keeps_its_creator_and_profile_across_a_reload`; USE_CASES.md entries
  - Done: the named tests at those paths (the provider's earlier tests moved there from `bus_terminal::pane_holder`, `bus_terminal::pane_provider` and `reload::pane_provider`); `the_pane_provider_reloads_after_the_server` replaces the executable and checks the provider runs the new inode (`/proc/<pid>/exe`, `lsof` on macOS) with the same pid; `the_pane_methods_are_provided_by_the_pane_provider` also checks that a frame goes on the bus with no content encoding though the pane process compressed it. D7's shim copies: the core keeps each pane's creator from `pane.list` (`forward::Table::known`) and owns the copy by it (`bus_terminal::pane_provider::a_copy_of_the_clipboard_shims_is_owned_by_the_panes_creator`)

## 6. Documents

- [x] 6.1 README "Panes", "The bus" (`[namespaces]`, the built-in instance, instances across a reload, `bus.authorize`), "Reload"; the process model line of `openspec/config.yaml`
  - Done: README also in its crate list and process model, "Services" (`clipboard.offer`), "Instances", "Rights", "Metrics", "Build" (feature `panes`), the `tilr.v1` Hello wait, the agent socket and the sandbox leftovers; AGENTS.md (crates, the feature `panes` and its clippy run); USE_CASES.md paths of the moved files; delta specs for `Call.caller`, `bus.connection_ended`, the start wait, `pane.applied {pane_ids}`, `clipboard.offer` and the metrics families
- [x] 6.2 `openspec/design/unified-bus.md`: the non-goal and T1's rejected variant removed; B5, B6, B10, B13, T1, T7 and "Reload and reconnect" in the new terms; `openspec/ROADMAP.md` row; the Purpose of `bus-terminal` and `component-bus`
  - Done: also B1, B2, B4 (`Call.caller`, `Event.scope_owner`), B14, T6, O3, O4 and the risks

## 7. Checks and archive

- [ ] 7.1 The full check of `AGENTS.md` (Linux, `scripts/linux.sh`); macOS: `cargo nextest` with the SDK settings of `AGENTS.md` (the pane provider and Seatbelt panes on macOS)
- [ ] 7.2 `openspec validate --all --strict`; archive the change
