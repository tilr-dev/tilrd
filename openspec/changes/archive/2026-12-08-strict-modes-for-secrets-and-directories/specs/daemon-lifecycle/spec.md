## RENAMED Requirements

- FROM: `### Requirement: An existing state directory is made private`
- TO: `### Requirement: An existing state directory must be private`

## MODIFIED Requirements

### Requirement: Runtime directory and socket modes
**ID**: daemon-lifecycle-runtime-directory-and-socket-modes
The server SHALL make a missing runtime or socket directory 0700. An existing one MUST be a real directory of the server's euid with no group or other bits, else the server MUST refuse to start (`the <kind> <dir> is open to other users (mode 0755); it must be 0700: run `chmod 700 <dir>``) and leave it as it is; `tilr` checks the default runtime directory alike. The socket, the lock file and `tilrd.log` SHALL be 0600. The peer-uid check is in `access-control`.

**Verified by**: `local::the_socket_is_the_users_alone_and_asks_no_token`, `local::a_socket_directory_open_to_others_is_refused_and_left_as_it_is`, `auth::a_loose_runtime_directory_is_refused` and itests `UC-005` (`uc_005.py::on_a_clean_system_tilr_makes_its_directories_private`), `UC-034` (`uc_034.py::another_user_cannot_use_the_socket`).

#### Scenario: Modes after a start
- **WHEN** `tilr new -d` started a server on the default socket
- **THEN** the runtime directory is 0700, `tilrd.sock` and `tilrd.sock.lock` are 0600, and the lock file holds the server's pid

#### Scenario: Another user
- **WHEN** uid 65534 runs `tilr --socket <socket> ls` against the user's socket
- **THEN** it fails with `Permission denied`

#### Scenario: Directory open to others
- **WHEN** the runtime directory, or the directory of a `--socket` path, exists with mode 0755 and `tilrd` starts
- **THEN** it exits non-zero naming the directory, `mode 0755`, `it must be 0700` and `chmod 700 <dir>`, and the directory is still 0755 (was: set to 0700 for the default runtime directory)

### Requirement: An existing state directory must be private
**ID**: daemon-lifecycle-an-existing-state-directory-must-be-private
At start, and in the check a reload makes of its successor, an existing state directory MUST be a real directory of the server's euid with no group or other bits, else the server MUST refuse (`the state directory <dir> is open to other users (mode 0755); it must be 0700: run `chmod 700 <dir>``, `belongs to another user`, `is a symbolic link`) before it reads or writes anything there, and MUST NOT change it. A reload that is refused leaves the old server running. A missing one is made 0700.

**Verified by**: `auth::a_loose_state_directory_is_refused`, `auth::a_state_directory_of_a_link_is_refused`, `reload::a_reload_into_a_loose_state_or_runtime_directory_is_refused`.

#### Scenario: Loose state directory
- **WHEN** the state directory exists with mode 0755 and holds `server-id` and the token, and `tilrd` starts
- **THEN** it exits non-zero with the message above and the directory is still 0755 (was: set to 0700)
- **WHEN** the directory is made 0700 and `tilrd` starts
- **THEN** the server keeps its id and token

#### Scenario: Reload into a loose directory
- **WHEN** the state or runtime directory is made 0755 while a server runs and a reload is requested
- **THEN** the reload is refused with the message, and the old server keeps serving

## ADDED Requirements

### Requirement: A socket in a shared directory is served in a directory of the user's own
**ID**: daemon-lifecycle-a-socket-in-a-shared-directory-is-served-in-a-directory-of-the-users-own
When the directory of the socket path is shared (world-writable and sticky, `mode & 0o1002 == 0o1002`, like `/tmp`), `tilrd` SHALL serve the socket at `<dir>/tilr-<euid>/<name>`, making that directory 0700, and `tilr` SHALL reach the same socket for the same `--socket` or `$TILR_SOCKET`. Nothing is made at the path asked for.

**Verified by**: `local::a_shared_socket_directory_gets_the_server_a_directory_of_its_own`, `client::a_socket_in_a_shared_directory_is_served_in_a_directory_of_the_users_own`, `local::tests::a_socket_in_a_shared_directory_goes_into_a_directory_of_the_user`, `local::tests::mapped_socket_looks_at_the_directory_on_disk`.

#### Scenario: Socket in a sticky 1777 directory
- **WHEN** `tilr --socket <shared>/s.sock new -d` runs and `<shared>` is 1777
- **THEN** the server serves `<shared>/tilr-<uid>/s.sock`, that directory is 0700, `<shared>/s.sock` does not exist, and `tilr --socket <shared>/s.sock ls` reaches the same server
