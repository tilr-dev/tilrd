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

## REMOVED Requirements

### Requirement: tilrd provides the terminal's methods on the bus
**ID**: bus-terminal-tilrd-provides-the-terminal-s-methods-on-the-bus
**Reason**: The pane methods are provided by the pane provider, a participant of its own; `tilrd` keeps the service methods.
**Migration**: See "The core and the pane provider share the terminal's methods"; clients call the same method names without a target.
