## MODIFIED Requirements

### Requirement: tilrd ps lists the panes of a running server
**ID**: panes-tilrd-ps-lists-the-panes-of-a-running-server
`tilrd ps` (hidden) SHALL call `pane.list` over the bus on its Unix socket, or at `--url ws://HOST:PORT` with the token from the state directory, and print the header `PANE PID SIZE VIEWERS CWD  COMMAND` and one line per pane, oldest first: id, pane process pid, `<cols>x<rows>`, viewers, cwd, the command joined by spaces or `(shell)`; it SHALL exit 0.

**Verified by**: `panes::ps_lists_the_panes_of_a_running_server`.

#### Scenario: One pane
- **WHEN** one 100 x 30 pane runs `/bin/sh` and `tilrd ps --url <server>` runs
- **THEN** it prints two lines, the second starting with the pane id, the pane process pid and `100x30` and ending with `/bin/sh`

### Requirement: tilrd ps can tell the server's version
**ID**: panes-tilrd-ps-can-tell-the-server-s-version
`tilrd ps --server-version` SHALL print the `server_version` from `server.info` instead of the table. A server that does not answer within 5 s, or returns a bus error, SHALL make `tilrd ps` fail.

**Verified by**: `panes::ps_lists_the_panes_of_a_running_server`.

#### Scenario: Server version
- **WHEN** `tilrd ps --url <server> --server-version` runs
- **THEN** it prints the server's version and exits 0
