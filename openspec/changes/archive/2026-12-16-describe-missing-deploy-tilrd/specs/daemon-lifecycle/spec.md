## MODIFIED Requirements

### Requirement: tilr starts tilrd detached
**ID**: daemon-lifecycle-tilr-starts-tilrd-detached
When a command that starts the server (see the `tilr-cli` spec) finds nothing accepting on the local socket, `tilr` SHALL make the socket's directory (0700), take the socket's lock itself and start `tilrd --socket <socket> --lock-fd <fd>` with the locked descriptor inherited, which the server adopts as its lock. The server SHALL run detached: a grandchild of `tilr`, leading a session of its own with no controlling terminal. `tilr` SHALL wait up to 15 s for the socket to accept connections.

**Verified by**: `client::the_first_tilr_starts_a_detached_server_and_the_next_one_uses_it` and itests `UC-010` (`uc_010.py::tilr_without_a_running_daemon_starts_tilrd_detached_and_connects`).

#### Scenario: First tilr on an empty machine
- **WHEN** no tilrd runs and the user runs `tilr` in a terminal
- **THEN** exactly one tilrd runs, its session id is its pid, it has no controlling terminal and is not a child of `tilr`
- **AND** after the client's terminal hangs up, that tilrd is still running

#### Scenario: The started process
- **WHEN** `tilr` starts tilrd
- **THEN** tilrd's stdin is `/dev/null`, its stdout and stderr are appended to `tilrd.log` (0600) next to the socket, its working directory is `/`, and `TILR_PANE`, `TILR_SOCK`, `TILR_SERVER` and `NOTIFY_SOCKET` are removed from its environment

#### Scenario: Which tilrd
- **WHEN** `tilr` looks for the executable to start the local server
- **THEN** it takes `tilrd` next to the `tilr` executable, else the first executable `tilrd` on `PATH`, else `$TILRD`, and with none fails with `no tilrd to start: none next to <tilr>, none on PATH, and $TILRD is not set`

#### Scenario: Server fails to start
- **WHEN** the started tilrd exits before it listens, or nothing listens after 15 s
- **THEN** `tilr` fails with `tilrd stopped before it listened on <socket>:` or `no tilrd listens on <socket> after 15s; its log (<log>):`, followed by the last lines of the log
