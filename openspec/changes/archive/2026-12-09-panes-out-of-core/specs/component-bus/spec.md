## MODIFIED Requirements

### Requirement: Calls are routed by target or by method
**ID**: component-bus-calls-are-routed-by-target-or-by-method
A `Call` with a `target` SHALL go to that participant; one without SHALL go to a live, non-draining provider of the method, chosen by the method's `select`: in turn in connection order for `ROUND_ROBIN`, the provider that sent `Activate` last (else the last connected) for `LAST_ACTIVE`. Methods in the namespaces `bus`, `server`, `fs`, `exec` and `clipboard` SHALL be provided by `tilrd` only; a `Hello` providing one MUST be refused with `ConnectionError{code: "reserved"}`. Methods of a namespace held in `[namespaces]` SHALL be provided only by its holder; a `Hello` of another participant providing one MUST be refused with `ConnectionError{code: "reserved"}` naming the holder, and a call of one while the holder is not connected SHALL be answered `unavailable` with `no provider of <method> is connected`.

**Verified by**: `bus::calls_go_round_robin_over_the_providers`, `bus::last_active_goes_to_the_provider_that_activated_last`, `bus::reserved_namespaces_cannot_be_provided`, `bus::a_held_namespace_is_provided_by_its_holder_only`.

#### Scenario: Two workers
- **WHEN** instances `t-1` and `t-2` provide `test.whoami` and the owner calls it four times without a target
- **THEN** the replies are `t-1`, `t-2`, `t-1`, `t-2`

#### Scenario: Two windows
- **WHEN** participants `w-1` and `w-2` provide `ui.notify` with `LAST_ACTIVE`, `w-2` sends `Activate`, then `w-1` sends `Activate`, and the owner calls `ui.notify`
- **THEN** `w-1` handles it

#### Scenario: Pretending to be the core
- **WHEN** an instance says `Hello` providing `server.info`
- **THEN** it receives `ConnectionError` with code `reserved` and is restarted with backoff

#### Scenario: Pretending to be the pane provider
- **WHEN** `pane` is held by `panes` and instance `t-1` says `Hello` providing `pane.create`
- **THEN** it receives `ConnectionError` with code `reserved` naming `panes`, and `pane.create` is still answered by `panes`

### Requirement: Instances come from bus.toml
**ID**: component-bus-instances-come-from-bus-toml
The server SHALL read `bus.toml` in its configuration directory at start and on `bus.reload_config`, with only the keys `call_timeout_ms`, `drain_ms`, `[namespaces]` (`<namespace> = "<participant>"`), `[modules.<name>]` (`command`, `cwd`, `env`) and `[instances.<name>]` (`module`, `connect`, `autostart`, `rights`, `env`), and SHALL start every instance whose `autostart` is not false. While `pane` is held by `panes` (the default), the server SHALL also have the built-in instance `panes` of module `tilr-panes` (this executable as `tilrd panes`, or `tilrd --config <file> panes` when the server was given a configuration file with `--config` or `TILR_CONFIG`), whose `autostart`, `env` and `rights` an `[instances.panes]` entry may set. A missing file SHALL mean only the built-in instance.

**Verified by**: `bus::an_instance_from_bus_toml_is_started_and_answers`, `bus::the_built_in_pane_provider_runs_without_bus_toml`.

#### Scenario: One instance
- **WHEN** `bus.toml` defines module `t` (the test runtime) and instance `t-1` with `rights.provide = ["test.*"]`, and the server starts
- **THEN** `tilr bus ls` lists `t-1` and `panes` as `up` and `tilr bus call test.echo hi` prints `hi`

#### Scenario: Not autostarted
- **WHEN** an instance has `autostart = false`
- **THEN** it is listed as `stopped` and no process runs for it until `bus.start`

#### Scenario: No bus.toml
- **WHEN** the server starts without `bus.toml`
- **THEN** `tilr bus ls` lists `panes` as `up` and nothing else

### Requirement: A bad bus.toml does not stop the server
**ID**: component-bus-a-bad-bus-toml-does-not-stop-the-server
A `bus.toml` with an unknown key (including the old `calls`, whose message SHALL name `rights`), a wrong type, an instance naming no module, an empty `command`, a duplicate or reserved instance name (`owner`, `tilrd`, `bus…`), a reserved namespace in `[namespaces]` or a socket path over the platform limit (104 bytes macOS, 108 Linux) SHALL be logged naming the file and the reason; at start the server SHALL serve panes as usual with only the built-in instance `panes`, and `bus.reload_config` SHALL answer `bad_config` and change nothing.

**Verified by**: `bus::a_bad_bus_toml_leaves_panes_working`, `bus::reloading_a_bad_bus_toml_changes_nothing`, `bus::a_socket_path_that_is_too_long_is_a_config_error`.

#### Scenario: Misspelt key at start
- **WHEN** `bus.toml` says `[instances.t-1] modul = "t"` and the server starts
- **THEN** the log names `bus.toml` and `modul`, panes can be created, and `tilr bus ls` lists only `panes`

#### Scenario: The old key
- **WHEN** `bus.toml` says `[instances.t-1] calls = ["test.*"]`
- **THEN** the reason says `calls` was replaced by `[instances.t-1.rights] call`

#### Scenario: Misspelt key on reload
- **WHEN** instance `t-1` runs, `bus.toml` is edited to contain an unknown key, and `tilr bus reload-config` runs
- **THEN** it exits 1 with `bad_config: ` and `t-1` keeps running with the same pid

## ADDED Requirements

### Requirement: Instances keep running across a reload of the server
**ID**: component-bus-instances-keep-running-across-a-reload-of-the-server
A reload of the server MUST NOT stop its instances: each instance's process and connection SHALL cross the exec, the instance SHALL be sent `ConnectionError{code: "reloading"}` on that connection before the exec without it being closed, and SHALL be accepted again with the same identity when it says `Hello` on it after the exec; what it sent before that `Hello` SHALL be skipped. An instance that ends its connection instead SHALL be restarted with backoff.

**Verified by**: `bus::an_instance_keeps_its_process_across_a_reload_of_the_server`, `bus::an_instance_that_exits_on_reloading_is_restarted`.

#### Scenario: Same pid after a reload
- **WHEN** instance `t-1` of the Rust test client runs and the server reloads
- **THEN** `bus.instances` lists `t-1` `up` with the same pid and `test.echo` answers through it

#### Scenario: An instance that does not resume
- **WHEN** an instance exits when it is told `reloading`
- **THEN** after the reload it is started again with backoff and `restarts` counts it

### Requirement: The holder of a namespace is told who calls
**ID**: component-bus-the-holder-of-a-namespace-is-told-who-calls
A `Call` the broker routes to the holder of the call's namespace SHALL carry `Call.caller` (`CallerInfo`): the caller's `connection_id`, `client_id`, `client_name`, `transport` (`unix`, `tcp` or `instance`) and `address`; `address` SHALL be the `tilr.v1` client's address for a connection the server makes in process for that client, and empty for any other. On every other call `caller` SHALL be unset, whatever the sender wrote.

**Verified by**: `bus_terminal::watching_a_pane_is_a_stream_of_frames`, `reconnect::a_client_back_on_a_new_connection_supersedes_its_old_one_at_once`.

#### Scenario: A bus watcher named by its caller
- **WHEN** the owner's connection named `watcher-test` opens `pane.output` of a pane and lists the pane
- **THEN** `PaneInfo.viewed_by` has a viewer with `client_name` `watcher-test` and identity `owner`

#### Scenario: Viewers named by their callers
- **WHEN** two `tilr.v1` clients with their own `client_id`s watch a pane over TCP and the owner lists it
- **THEN** `PaneInfo.viewed_by` names each client's `client_id` with an address starting `127.0.0.1:`

### Requirement: The holder of a namespace learns when a connection ends
**ID**: component-bus-the-holder-of-a-namespace-learns-when-a-connection-ends
When a connection ends the broker SHALL emit `bus.connection_ended {connection_id, superseded_by}`, `superseded_by` being the connection of the same participant and `client_id` that superseded it and 0 otherwise; the holder of a namespace SHALL then drop what it kept for that caller, or hand it on to the superseding connection.

**Verified by**: `reconnect::a_client_back_on_a_new_connection_supersedes_its_old_one_at_once`.

#### Scenario: A superseded client's viewer is handed on
- **WHEN** a `tilr.v1` client watching a pane comes back on a new connection while the old one is still open
- **THEN** the old connection is closed `superseded`, the pane counts one viewer fewer until the new connection subscribes, and then as many as before

### Requirement: The server takes clients once the pane provider said Hello
**ID**: component-bus-the-server-takes-clients-once-the-pane-provider-said-hello
A server that starts the built-in instance `panes` SHALL take no client on its TCP port or Unix socket before that instance said `Hello`, waiting at most the 30 s an instance has for its `Hello` and then logging `taking clients without the pane provider: <reason>` and taking clients; a server without the built-in instance SHALL not wait.

**Verified by**: `bus_terminal::the_pane_methods_are_provided_by_the_pane_provider`, `bus_terminal::without_a_pane_provider_pane_calls_are_refused`.

#### Scenario: The first call after start
- **WHEN** the server starts with default options and the owner connects and calls `bus.methods` at once
- **THEN** every `pane.*` method is listed with the provider `instance:panes`
