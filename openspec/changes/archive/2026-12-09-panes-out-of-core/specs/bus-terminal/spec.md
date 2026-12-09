## ADDED Requirements

### Requirement: The core and the pane provider share the terminal's methods
**ID**: bus-terminal-the-core-and-the-pane-provider-share-the-terminal-s-methods
On a server started with default options the built-in instance `panes` SHALL be the only provider of the `pane.*` methods, and `tilrd` SHALL provide the `server.*`, `fs.*`, `exec.*` and `clipboard.*` methods and no `pane.*` method; `fs.read`, `exec.run`, `clipboard.get`, `server.update` and `server.command` SHALL be streams on the bulk lane, `pane.output` an interactive stream.

**Verified by**: `bus_terminal::services::tilrd_provides_the_terminal_methods`, `bus_terminal::the_pane_methods_are_provided_by_the_pane_provider`.

#### Scenario: Methods listed
- **WHEN** the owner calls `bus.methods` on a server started with default options
- **THEN** `instance:panes` is the only provider of `pane.create`, `pane.list`, `pane.close`, `pane.resize`, `pane.input`, `pane.read`, `pane.applied`, `pane.input_finalize`, `pane.profiles` and `pane.output`, `tilrd` provides none of them, and `tilrd` is the only provider of `server.info`, `server.reload`, `server.update`, `server.command`, `fs.list`, `fs.stat`, `fs.read`, `fs.write`, `fs.mkdir`, `fs.rename`, `fs.delete`, `fs.watch`, `fs.unwatch`, `exec.run`, `exec.input`, `exec.signal`, `clipboard.put` and `clipboard.get`

#### Scenario: Calls answered as before
- **WHEN** the owner creates a pane, watches it with `pane.output`, types `echo hi` and reads it with `pane.read`
- **THEN** the frames and the text show `hi`, and `pane.created` and `pane.exited` reach a subscriber of `pane.*` with scope `pane:<id>`, as before the pane provider was separate

### Requirement: Pane methods without a pane provider are refused
**ID**: bus-terminal-pane-methods-without-a-pane-provider-are-refused
A server whose pane provider is not running (`[instances.panes] autostart = false`, stopped, or between its restarts) SHALL start and serve every other method; each `pane.*` call SHALL be answered `unavailable` with `no provider of <method> is connected`, the connection kept, and a `tilr.v1` pane message SHALL be answered with an `Error` carrying the same reason once the provider is known not to be starting.

**Verified by**: `bus_terminal::without_a_pane_provider_pane_calls_are_refused`.

#### Scenario: No panes configured
- **WHEN** `bus.toml` says `[instances.panes] autostart = false`, the server starts and the owner calls `pane.create {}` and then `server.info`
- **THEN** `pane.create` is `unavailable` with `no provider of pane.create is connected` and `server.info` answers

### Requirement: Another participant can provide the panes
**ID**: bus-terminal-another-participant-can-provide-the-panes
A participant named for `pane` in `[namespaces]` SHALL be the provider of the `pane.*` methods it declares and the only emitter of `pane.*` events besides `tilrd`; the built-in instance `panes` SHALL then not be started.

**Verified by**: `bus_terminal::another_participant_provides_the_panes`.

#### Scenario: A test provider
- **WHEN** `bus.toml` says `[namespaces] pane = "t-1"` and instance `t-1` of the test runtime provides `pane.create`, and the owner calls `pane.create {}`
- **THEN** `t-1` answers it, `bus.instances` lists no `panes`, and `bus.methods` lists `pane.create` under `instance:t-1` only

### Requirement: tilr.v1 pane messages are forwarded to the pane provider
**ID**: bus-terminal-tilr-v1-pane-messages-are-forwarded-to-the-pane-provider
While `tilr.v1` is served, the server SHALL answer its pane messages (create, close, list, subscribe, input, resize, finalize, the pushed pane list, frames, exits, input acknowledgements and the applied counters of `HelloAck`) by calls and streams to the pane provider made on a bus connection of its own for each `tilr.v1` client, with identity `owner` and that client's `client_id`; a pane made by either protocol SHALL be seen, typed into and closed by both.

**Verified by**: `panes::a_pane_runs_commands_and_reports_how_its_shell_exited`, `bus_terminal::a_pane_of_tilr_v1_is_served_by_the_pane_provider`.

#### Scenario: Created over tilr.v1
- **WHEN** a `tilr.v1` client creates a pane, subscribes and types `echo hi`
- **THEN** its frames show `hi`, and the owner's `pane.list` on the bus lists the pane with `created_by` `owner`

## MODIFIED Requirements

### Requirement: Numbered input is applied once across reconnects
**ID**: bus-terminal-numbered-input-is-applied-once-across-reconnects
Input with `input_seq` > 0 SHALL need a `client_id` in `Hello` (else `bad_request: numbered input requires a stable client_id`) and SHALL be applied at most once per `client_id` and pane; `pane.applied {}` SHALL answer within 5 s the caller's applied counters per running pane it sent numbered input to, and `pane.applied {pane_ids}` those of the running panes named (a pane that does not run is left out); input naming a missing pane SHALL get a terminal `not_found`, no counter changed. `pane.input_finalize {}` SHALL end the session; an unfinalized one is forgotten an hour after its last connection.

**Verified by**: `input_delivery::applied_input_with_a_lost_ack_is_not_applied_twice`, `input_delivery::numbered_input_requires_a_stable_client_id`, `input_delivery::missing_pane_input_is_rejected_and_reclaimed_across_reconnect`, `input_delivery::finalized_sessions_do_not_accumulate_delivery_history`, `input_delivery::a_stuck_pane_does_not_block_other_panes_hello`, `bus_terminal::numbered_input_is_applied_once_across_reconnects`, `bus_terminal::failpoints::an_input_whose_reply_was_lost_is_applied_once`, `bus_terminal::a_replayed_input_still_pending_is_written_once`, `bus_terminal::failpoints::a_stuck_pane_is_closed_by_pane_applied`, `bus_terminal::internal_fields_cannot_be_forged`.

#### Scenario: Lost acknowledgement
- **WHEN** a connection ends after input was applied but before its reply arrived, and the client reconnects within an hour and calls `pane.applied`
- **THEN** the answer reports that `input_seq`, and replaying it does not apply it again

#### Scenario: Pending duplicate
- **WHEN** an input is replayed while some of its bytes are still pending for the pty
- **THEN** only the original pending bytes are written and the replayed call is answered after their final byte

#### Scenario: Full outbox
- **WHEN** another input would exceed the client library's 4 MiB or 4096 queued inputs
- **THEN** admission fails visibly, the call is not sent and the queued input stays available for replay

#### Scenario: Finalized and expired sessions
- **WHEN** a client finalizes after all its input was answered, and another disconnects without finalizing for an hour
- **THEN** `pane.applied` reports no counters for either afterwards, numbered input on the finalized connection is refused, and bytes still queued for a pty are written

#### Scenario: A stuck pane does not block the others
- **WHEN** a pane process the client sent numbered input to stops reading its input pipe and the client calls `pane.applied`
- **THEN** within 5 s the stuck pane is closed and the answer carries the counters of the other panes

#### Scenario: Every pane named
- **WHEN** a pane runs that a `tilr.v1` client with a new `client_id` never typed into, and that client says `Hello`
- **THEN** its `HelloAck.applied_input` lists that pane with `seq` 0: the server asked `pane.applied` naming every pane the pane provider lists

#### Scenario: Internal fields cannot be forged
- **WHEN** a participant sends `pane.input` with fields the pane provider uses internally towards pane processes
- **THEN** no such field exists in `tilr.pane.v1`, and no other identity's delivery state changes

### Requirement: Copies in a pane on the bus
**ID**: bus-terminal-copies-in-a-pane-on-the-bus
A copy made in a pane SHALL emit `pane.copied {pane_id, transfer_id, mime, total_size}` from `tilrd` (scope `pane:<id>`, `scope_owner` the pane's creator), and `clipboard.get {transfer_id}` SHALL stream its content on the bulk lane, `pane_id`, `mime` and `total_size` on the first chunk, until a newer copy replaces it (then `not_found`); a caller the authorizer does not let access the copy's pane SHALL get `not_found` as well. The pane provider SHALL hand an OSC 52 copy to the clipboard with `clipboard.offer {offer_id, pane_id, creator, mime, total_size, data, last}`, one call per chunk, answered with the `transfer_id` on the `last`; `clipboard.offer` from anyone but the holder of `pane` SHALL be `denied`. A copy of the clipboard shims SHALL be owned by the pane's creator as the server read it with `pane.list`.

**Verified by**: `bus_terminal::services::a_copy_in_a_pane_is_an_event_and_its_content_a_stream`, `bus_terminal::services::failpoints::a_copy_of_a_pane_the_caller_may_not_access_is_not_found`, `clipboard::a_large_copy_comes_in_chunks_and_a_newer_one_replaces_it`, `bus_terminal::pane_provider::a_copy_in_a_pane_of_the_pane_provider_is_offered_to_the_core`, `bus_terminal::pane_provider::a_copy_of_the_clipboard_shims_is_owned_by_the_panes_creator`.

#### Scenario: Copy reaches a subscriber
- **WHEN** a subscriber of `pane.copied` watches while a program prints OSC 52 with `hello`
- **THEN** it receives `pane.copied` with scope `pane:<id>` and `clipboard.get` with its `transfer_id` streams `hello`; after a newer copy the old `transfer_id` is `not_found`

#### Scenario: Offered by the pane provider
- **WHEN** a program prints OSC 52 with `hello` in a pane that `token:web` created
- **THEN** `pane.copied` comes from `tilrd` with `scope_owner` `token:web`, `token:web` reads `hello` with `clipboard.get`, and a `clipboard.offer` by another participant is `denied`

#### Scenario: A copy of the clipboard shims
- **WHEN** a program runs `wl-copy shimmed` in a pane that `token:web` created
- **THEN** `pane.copied` has `scope_owner` `token:web` and `token:web` reads `shimmed` with `clipboard.get`

## REMOVED Requirements

### Requirement: tilrd provides the terminal's methods on the bus
**ID**: bus-terminal-tilrd-provides-the-terminal-s-methods-on-the-bus
**Reason**: The pane methods are provided by the pane provider, a participant of its own; `tilrd` keeps the service methods.
**Migration**: See "The core and the pane provider share the terminal's methods"; clients call the same method names without a target.
