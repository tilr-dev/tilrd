## MODIFIED Requirements

### Requirement: Command set
**ID**: tilr-cli-command-set
`tilr` SHALL speak `tilr.bus.v1` and offer `new`, `attach` (alias `a`), `ls` (alias `list`), `kill`, `kill-server`, `ps`, `profiles`, `bus` (see `component-bus` and `bus-acl`), `version`, `token`, `cloud login|status|logout`, `update`, `deploy`, `service install|uninstall`, `edit` and `open`, and the global options `--socket PATH`, `--connect URL` and `--token TOKEN` (also `TILR_SOCKET`, `TILR_CONNECT`, `TILR_TOKEN`). Bare `tilr` SHALL run `attach`. `edit` and `open` SHALL not connect to tilrd.

**Verified by**: `client::the_first_tilr_starts_a_detached_server_and_the_next_one_uses_it`, `client::tilr_edit_in_a_pane_asks_the_server_of_the_pane`, `client::tilr_profiles_lists_the_profiles_of_the_server`, `client::tilr_bus_call_prints_the_reply`.

#### Scenario: No subcommand
- **WHEN** the user runs `tilr` in a terminal
- **THEN** it attaches to the pane used last, or makes one and attaches to it

#### Scenario: Version flag
- **WHEN** the user runs `tilr --version`
- **THEN** it prints `tilr <version> (<platform>)`

#### Scenario: edit needs no server connection
- **WHEN** `tilr edit FILE` runs in a pane
- **THEN** the request goes over `$TILR_SOCK` as the `clipboard-host-events` spec says, and no WebSocket connection to tilrd is made

#### Scenario: profiles and bus are commands
- **WHEN** the user runs `tilr profiles` and `tilr bus ls` on a server with no profiles and no `bus.toml`
- **THEN** both exit 0. Only `profiles` prints nothing. `bus ls` prints the full `bus.instances` JSON with participants and one instance, `panes` in state `up`

### Requirement: new
**ID**: tilr-cli-new
`tilr new [-d] [--cwd DIR] [--profile NAME] [-- CMD…]` SHALL call `pane.create` with terminal size (default 80x24), words after `--` (default profile command or login shell), profile name (default empty) and absolute `--cwd`. Omitted cwd SHALL be empty for a profile and the current directory otherwise. It SHALL attach unless `-d` prints the full id on one line and exits 0. A refusal SHALL print its message and exit 1.

**Verified by**: `client::the_first_tilr_starts_a_detached_server_and_the_next_one_uses_it`, `client::kill_server_ends_the_shells_and_removes_the_socket`, `client::tilr_new_with_a_profile_starts_in_the_profiles_directory`.

#### Scenario: Detached new
- **WHEN** the user runs `tilr new -d -- sleep 1000`
- **THEN** stdout is the pane id and a newline, and `tilr ps` lists that pane with command `sleep 1000`

#### Scenario: Detached new with a profile
- **WHEN** the user runs `tilr new -d --profile demo` in `/tmp`, and `demo` says `cwd = "~"` and `command = ["sleep", "1000"]`
- **THEN** stdout is the pane id, and the pane runs `sleep 1000` in the home directory, not in `/tmp`

#### Scenario: Unknown profile
- **WHEN** the user runs `tilr new -d --profile nope` and there is no such profile
- **THEN** stderr says `create pane: no such profile: nope` and the exit status is 1

### Requirement: Token for a remote target
**ID**: tilr-cli-token-for-a-remote-target
For a `connect` target the token SHALL be `--token` / `TILR_TOKEN`, else the file's `token`; when the target's host is on the loopback (`localhost`, an address in `127.0.0.0/8`, `::1`), else the `token` file in the state directory (`$TILR_STATE_DIR`, else `$XDG_STATE_HOME/tilr`, else `~/.local/state/tilr`), trimmed; else empty. The token from the state directory MUST NOT be sent to any other host, a name that resolves to the loopback included.

**Verified by**: unit tests `target::tests::the_command_line_beats_the_file`, `target::tests::the_stored_token_goes_to_loopback_targets_only` (crates/tilr/src/target.rs).

#### Scenario: Own machine's port without a token
- **WHEN** the user runs `tilr --connect ws://127.0.0.1:7890 ls` with no token given anywhere
- **THEN** the `Hello.access_token` is the contents of `~/.local/state/tilr/token`

#### Scenario: Remote target without its own token
- **WHEN** `tilr --connect ws://example.net:7890 ls` runs with a token in the state directory and none given for that target
- **THEN** the `Hello` sent carries an empty token

#### Scenario: Remote target with its own token
- **WHEN** `tilr --connect ws://example.net:7890 --token T ls` runs, or `client.toml` gives `token = "T"`
- **THEN** the `Hello` sent carries `T`

### Requirement: Which commands start the local server
**ID**: tilr-cli-which-commands-start-the-local-server
For a local target, `new`, `attach` with no pane (and bare `tilr`), `token`, `cloud …` and `update` SHALL start tilrd when none serves the socket, as the `daemon-lifecycle` spec says. `ls`, `ps`, `kill`, `attach PANE`, `kill-server`, `version`, `profiles` and every `bus` command SHALL start nothing. A `--connect` target SHALL never be started.

**Verified by**: `client::the_first_tilr_starts_a_detached_server_and_the_next_one_uses_it`, `client::a_socket_left_by_a_killed_server_is_replaced_by_the_next_tilr`, itests `UC-014` (`uc_014.py::after_a_sigkill_the_next_tilr_replaces_the_socket_and_starts_a_new_daemon`), `UC-017` (`uc_017.py::kill_server_leaves_no_process_and_no_socket`).

#### Scenario: Inspect or administer a stopped server
- **WHEN** no local server runs and the user invokes `tilr profiles` or any `tilr bus` command with valid arguments
- **THEN** it exits 1 with `no tilrd runs` and leaves the server stopped

#### Scenario: ls on an empty machine
- **WHEN** no tilrd runs and the user runs `tilr ls`
- **THEN** it exits non-zero with `no tilrd runs at <socket> (<error>)` on stderr and no tilrd is started

#### Scenario: new on an empty machine
- **WHEN** no tilrd runs and the user runs `tilr new -d`
- **THEN** a tilrd is started, a pane is made and its id is printed

#### Scenario: Nothing at a remote address
- **WHEN** nothing listens at the `--connect` URL
- **THEN** the command fails with `no tilrd answers at <url> (<error>)`

### Requirement: Connecting and saying hello
**ID**: tilr-cli-connecting-and-saying-hello
Every connection SHALL be a WebSocket (to `ws://localhost/` over the Unix socket, or to the URL over TCP with `TCP_NODELAY`) that begins with bus `Hello` carrying `protocol_version` = `PROTOCOL_VERSION`, `client_name` `tilr`, `access_token` (empty on the socket) and the `client_id`. Connecting and the `HelloAck` SHALL take at most 5 s (`<target> did not answer`), and each request (`pane.list`, `pane.create`) at most 10 s (`the server did not answer`).

**Verified by**: itests `UC-015` (`uc_015.py::another_programs_listener_at_the_socket_is_left_alone`) for the foreign listener; the timeouts and the version mismatch are untested.

#### Scenario: Other protocol version
- **WHEN** the `HelloAck.protocol_version` differs from the client's
- **THEN** the command fails with `the server speaks protocol N, tilr M`; a `ConnectionError` instead of `HelloAck` fails with its message

#### Scenario: Foreign listener at the socket
- **WHEN** another program listens on the local socket path, its lock is free, and the user runs `tilr`
- **THEN** `tilr` fails with `something that is not tilrd listens on <socket> (nothing was removed): …` and the socket is left as it was

### Requirement: Default pane
**ID**: tilr-cli-default-pane
The pane used last SHALL be the one with the greatest `max(PaneInfo.used_at_ms, created_at_ms)` (ties by `created_at_ms`), leaving out the pane `tilr` runs in (`$TILR_PANE`). `attach` with no pane SHALL attach to it, or, with no such pane, SHALL make one (`pane.create` with the terminal size and the current directory) and attach to it. `attach` of the pane `tilr` runs in SHALL fail with `<id> is the pane this runs in: it cannot show itself`.

**Verified by**: unit test `tests::the_pane_used_last_is_attached_to` (crates/tilr/src/main.rs), itests `UC-011` (`uc_011.py::a_second_tilr_attaches_to_the_same_daemon_and_pane`).

#### Scenario: Second tilr
- **WHEN** one `tilr` is attached and a second `tilr` is started with no arguments
- **THEN** the second attaches to the same pane and input typed in one is seen in the other

#### Scenario: Own pane left out
- **WHEN** `tilr` runs inside pane A and pane A was used last
- **THEN** `tilr` attaches to the pane used last among the others

### Requirement: kill
**ID**: tilr-cli-kill
`tilr kill [PANE]` SHALL close the named pane, else the pane it runs in (`$TILR_PANE`), else the pane used last, by waiting for `pane.close` to confirm termination. It SHALL fail with `pane <id> is still there` after 10 s and with `no panes` when there is none to choose.

**Verified by**: `client::kill_closes_the_named_pane_and_the_current_one`.

#### Scenario: Kill with no panes
- **WHEN** the server has no panes and the user runs `tilr kill`
- **THEN** it exits non-zero with `no panes`

### Requirement: kill-server
**ID**: tilr-cli-kill-server
`tilr kill-server` SHALL work on the local tilrd only. It SHALL take the server's pid from the socket's peer credentials and the pane processes' pids from `pane.list`, send the server SIGTERM, and wait until the socket's lock is free or gone, the server is gone and every pane process is gone, failing with `tilrd (pid N) did not stop within 10s` after 10 s.

**Verified by**: `client::kill_server_ends_the_shells_and_removes_the_socket`, itests `UC-017` (`uc_017.py::kill_server_leaves_no_process_and_no_socket`).

#### Scenario: Stop the server
- **WHEN** a pane runs `sleep 1000` and the user runs `tilr kill-server`
- **THEN** it exits 0 once the server and the pane process are gone and the socket and lock file are removed
- **AND** a second `tilr kill-server` fails with `no tilrd runs at <socket>`

#### Scenario: Remote target
- **WHEN** the user runs `tilr --connect ws://h:7890 kill-server`
- **THEN** it fails with `kill-server stops the local tilrd; a server at --connect is stopped where it runs`

### Requirement: version
**ID**: tilr-cli-version
`tilr version` SHALL print `tilr <version> (<platform>)`, then exactly `tilrd <server.info.server_version> at <target>` followed by a separate `tilrd update channel: <server.info.update_channel>` line when that field is non-empty. An older server's empty field SHALL omit the channel line. With nothing listening it SHALL instead print `tilrd is not running at <target>`. It SHALL exit 0 in both cases and start nothing.

**Verified by**: `client::the_first_tilr_starts_a_detached_server_and_the_next_one_uses_it`, `client::version_reports_the_configured_update_channel` and `client::version_omits_the_channel_for_an_older_server`.

#### Scenario: Versions
- **WHEN** a tilrd runs and the user runs `tilr version`
- **THEN** the first line starts with `tilr ` and the second with `tilrd `

#### Scenario: Server update channel
- **WHEN** `tilr version` connects to a server configured for `beta` (or with the channel key absent)
- **THEN** the server version line is unchanged and the next line is `tilrd update channel: beta` (or `tilrd update channel: stable` respectively)

#### Scenario: Older server
- **WHEN** `tilr version` receives a `server.info` reply with an empty update_channel
- **THEN** it prints the server version line without a channel line

### Requirement: Server commands
**ID**: tilr-cli-server-commands
`tilr token`, `tilr cloud login [--url URL] [--name NAME]|status|logout` and `tilr update [--cdn URL]` SHALL run in the local tilrd (started if needed) via `server.command` with `argv` = the subcommand and its options. Output SHALL be shown as it arrives (`ExecOutput.stream` 2 on stderr, others on stdout); Ctrl+C SHALL cancel the stream once. With a `--connect` target they SHALL fail with `server commands run in the local tilrd; on another machine, run tilr there`.

**Verified by**: `client::server_commands_run_in_the_server` (token, cloud status, the `--connect` refusal).

#### Scenario: Token
- **WHEN** the user runs `tilr token`
- **THEN** stdout is exactly the contents of the state directory's `token` file

#### Scenario: Remote target refused
- **WHEN** the user runs `tilr --connect ws://127.0.0.1:9 token`
- **THEN** it exits non-zero

#### Scenario: Refused by the server
- **WHEN** the command stream fails with an error message
- **THEN** the command fails with that text

### Requirement: Attached terminal
**ID**: tilr-cli-attached-terminal
Attaching SHALL need stdin to be a terminal, else fail with ``attaching needs a terminal (`tilr ls`, `tilr new -d` do not)``. Attached, the terminal SHALL be in raw mode on the alternate screen with line wrap off and bracketed paste on, restored on every way out. On each (re)connection the client SHALL call `pane.resize` with the terminal size, open `pane.output` with 4 MiB credit, draw each frame and call `pane.resize` when the terminal is resized.

**Verified by**: `client::attached_in_a_terminal_it_types_reconnects_after_a_reload_and_detaches`, itests `UC-010` (`uc_010.py::tilr_without_a_running_daemon_starts_tilrd_detached_and_connects`).

#### Scenario: Shell in a pane
- **WHEN** no tilrd runs and the user starts `tilr` in a terminal
- **THEN** the terminal shows the shell prompt of a new pane, and typed input reaches it

### Requirement: How an attach ends
**ID**: tilr-cli-how-an-attach-ends
An attach SHALL end with one line on stdout and exit status 0: `[detached from pane XXXXXXXX]` (the first 8 characters of the id) on Ctrl+] d or end of input, `[pane XXXXXXXX exited with code N]` on `PaneExited`, `[pane XXXXXXXX is gone]` on a missing pane or it is gone after a reconnect, `[tilrd stopped]` when the local server stopped, and `[superseded by another connection of this client]` when the server closed the connection as superseded (4000).

**Verified by**: `client::attached_in_a_terminal_it_types_reconnects_after_a_reload_and_detaches`, itests `UC-016` (`uc_016.py::tilr_attaches_to_a_tilrd_running_in_the_foreground`), `UC-017` (`uc_017.py::kill_server_leaves_no_process_and_no_socket`), `client::an_attach_superseded_by_its_own_client_id_ends`.

#### Scenario: Detach
- **WHEN** the user presses Ctrl+] then d
- **THEN** `tilr` prints `[detached from pane …]`, exits 0 and the pane goes on

#### Scenario: Server stopped while attached
- **WHEN** the tilrd an attached `tilr` uses stops on SIGTERM
- **THEN** `tilr` prints `[tilrd stopped]` and exits 0

### Requirement: Reconnect while attached
**ID**: tilr-cli-reconnect-while-attached
An attached client SHALL detect lost connections and reconnect with the same `client_id`, retaining admitted input until acknowledged. It SHALL call `pane.applied` on reconnect and replay only unacknowledged input in order via `pane.input` or `pane.resize`. The delivery queue SHALL hold at most 4 MiB or 4096 messages; overflow SHALL visibly reject new input without discarding admitted input or advancing its sequence.

**Verified by**: `client::attach_replays_a_key_when_the_connection_ends_without_an_ack`, `client::attached_in_a_terminal_it_types_reconnects_after_a_reload_and_detaches`, itests `UC-014` (`uc_014.py::after_a_sigkill_the_next_tilr_replaces_the_socket_and_starts_a_new_daemon`).

#### Scenario: Connection loss and retry
- **WHEN** no message (including pongs) arrives for 15 s, a send fails, or a read fails
- **THEN** the client shows `tilr: disconnected (<why>), reconnecting… (Ctrl+] d detaches)` in reverse video on the bottom row and retries after 0.1 s, doubling waits up to 2 s
- **AND** it retains keys typed while disconnected except local prefix commands; a 4000 close ends the attach
- **AND** while connected it pings every 5 s

#### Scenario: Delivery queue overflow
- **WHEN** a key would exceed the delivery queue limit
- **THEN** the client displays `input buffer full`, preserves all admitted input, and does not advance the rejected input's sequence

#### Scenario: Reload of the server
- **WHEN** the server reloads while `tilr` is attached
- **THEN** `tilr` reconnects, checks `pane.list` for its pane, subscribes again, and admitted input typed before, during and after the disconnection reaches the pane without loss and in order; replay may duplicate input applied but not acknowledged before reload

#### Scenario: SIGKILLed server
- **WHEN** the local tilrd is killed with SIGKILL, so its socket refuses and its lock is free
- **THEN** the attached `tilr` prints `[tilrd stopped]` and exits 0

#### Scenario: Failed attempt
- **WHEN** a reconnect attempt fails for another reason
- **THEN** the status line shows the error and the attempt number, and the next attempt waits twice as long, at most 2 s

### Requirement: Reconnect attempts
**ID**: tilr-cli-reconnect-attempts
A reconnect attempt that connects but then fails to list the panes or to subscribe SHALL count as a failed attempt (status line, backoff), not end the attach. Keys SHALL be read while an attempt runs, so Ctrl+] d MUST detach at once also then.

**Verified by**: `client::an_error_right_after_a_reconnect_is_retried`, `client::detach_works_while_a_reconnect_attempt_hangs`.

#### Scenario: Error right after a reconnect
- **WHEN** a reconnect attempt connects and the connection is lost before `pane.list` is answered
- **THEN** `tilr` stays attached, shows the error on the status line and connects again, and keys typed once it is back reach the pane

#### Scenario: Detach while an attempt hangs
- **WHEN** a reconnect attempt is waiting on a socket that accepts but never answers and the user types Ctrl+] d
- **THEN** `tilr` prints `[detached from pane …]` and exits 0 at once, not after the 5 s connect timeout (the test allows 1 s)

### Requirement: Errors and exit status
**ID**: tilr-cli-errors-and-exit-status
A `tilr bus` method error SHALL print `<code>: <message>` on stderr and exit 1. Other failures SHALL print one message `tilr: <error with its causes>` on stderr and exit with status 1, except server commands, whose status comes from `ExecExit`, and usage errors, which are clap's (status 2). Successful commands SHALL exit 0.

**Verified by**: `client::a_file_in_the_way_is_left_alone_with_a_clear_error`, `client::a_socket_path_too_long_is_a_clear_error`.

#### Scenario: A file in the way
- **WHEN** a regular file sits at the socket path and the user runs `tilr new -d`
- **THEN** it exits non-zero, stderr says `not a socket (nothing was removed)` and the file is unchanged

### Requirement: Reconnect backoff reset
**ID**: tilr-cli-reconnect-backoff-reset
A reconnect attempt of an attached client SHALL succeed only when the server sends the first `Frame` of the pane on the new connection, its answer to the subscription. A loss of the connection before it, including a failed send of replayed input or of the subscription, SHALL count as a failed attempt. The wait before the next attempt and the attempt counter SHALL reset only on that first `Frame`.

**Verified by**: `client::a_server_closing_on_subscribe_is_retried_with_backoff`.

#### Scenario: Server closes on Subscribe
- **WHEN** after a reconnect the server lists the pane and then closes the connection on `pane.output` without a frame, several times in a row
- **THEN** each loss shows the error and the attempt number on the status line, the attempt number grows, and the waits before the next attempts are 0.1 s, 0.2 s, 0.4 s and so on up to 2 s

#### Scenario: Reset on the first frame
- **WHEN** a reconnect attempt receives the first frame of the pane
- **THEN** the attempt counter restarts and the next loss is retried after 0.1 s
