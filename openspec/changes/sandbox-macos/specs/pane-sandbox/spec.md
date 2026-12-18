## ADDED Requirements

### Requirement: The macOS profile carries paths as parameters only
**ID**: pane-sandbox-the-macos-profile-carries-paths-as-parameters-only
On macOS the server SHALL generate the Seatbelt profile from fixed rules and parameter names only, passing every path as a `-D NAME=VALUE` parameter, and SHALL keep it as `<runtime dir>/sandbox/<pane id>/profile.sb` (mode 0600) for the pane's life.

**Verified by**: unit tests `sandbox::macos::tests::paths_are_passed_as_parameters_only`, `sandbox::macos::tests::the_necessary_rules_are_always_present`, `sandbox::macos::tests::no_unix_socket_is_allowed_but_dns` (crates/tilrd/src/sandbox/macos.rs).

#### Scenario: A path with quotes
- **WHEN** a profile grants `read_write = ["~/a \"b\")"]` on macOS
- **THEN** `profile.sb` does not contain that path, and the pane can write in that directory

### Requirement: A sandboxed pane on macOS reaches only its own terminal
**ID**: pane-sandbox-a-sandboxed-pane-on-macos-reaches-only-its-own-terminal
On macOS a sandboxed pane SHALL read, write and control (`file-ioctl`) its own tty, `/dev/tty`, `/dev/ptmx` and the ptys opened inside the pane, and MUST NOT be able to open any other terminal device of the user. The profile MUST NOT carry a rule over all `/dev/ttys*`.

**Verified by**: `sandbox::a_sandboxed_pane_cannot_open_another_terminal`, unit test `sandbox::macos::tests::the_terminal_rule_names_only_the_panes_tty`.

#### Scenario: Another terminal of the user
- **WHEN** the test opens a pty outside the server and a sandboxed pane runs `cat <that slave>` while the test writes `secret` to its master
- **THEN** `cat` fails with a permission error and the pane's output does not contain `secret`

#### Scenario: A pty opened inside
- **WHEN** the pane runs `script -q /dev/null /bin/zsh -f -i`, then `sleep 50`, Ctrl+Z and `jobs`
- **THEN** `jobs` lists the suspended `sleep`

### Requirement: No sandbox when the server itself is sandboxed
**ID**: pane-sandbox-no-sandbox-when-the-server-itself-is-sandboxed
On macOS, when the start-up probe profile cannot be applied because the server already runs in a Seatbelt sandbox, `sandbox` MUST NOT be listed in `server.info.features`, a sandboxed profile SHALL be refused as the `pane-profiles` spec says, and the server SHALL log the reason.

**Verified by**: `sandbox::no_sandbox_when_the_server_itself_is_sandboxed`.

#### Scenario: Server started inside a sandbox
- **WHEN** the test starts the server under `sandbox-exec -p '(version 1)(allow default)'`
- **THEN** `sandbox` is missing from `server.info.features` and the log has a line starting `sandbox: ` that says the server itself runs in a sandbox

### Requirement: A pane's program cannot start its own Seatbelt sandbox
**ID**: pane-sandbox-a-pane-s-program-cannot-start-its-own-seatbelt-sandbox
Seatbelt does not nest: in a sandboxed pane on macOS, a program that applies its own Seatbelt sandbox SHALL fail to apply it, the pane's sandbox SHALL stay in force, and README SHALL name this as a limit.

**Verified by**: `sandbox::a_pane_cannot_nest_a_seatbelt_sandbox`.

#### Scenario: sandbox-exec inside
- **WHEN** a sandboxed pane runs `/usr/bin/sandbox-exec -p '(version 1)(allow default)' /usr/bin/touch <o>/n`
- **THEN** it fails with `Operation not permitted` and `<o>/n` does not exist

### Requirement: On macOS a binary made inside is a non-platform binary
**ID**: pane-sandbox-on-macos-a-binary-made-inside-is-a-non-platform-binary
On macOS the "programs made inside run inside" check SHALL use a binary the test build produced, copied into a `read_write` directory by the pane, since a copied Apple platform binary is killed by launch constraints also outside any sandbox.

**Verified by**: `sandbox::a_script_and_a_binary_made_inside_run_inside` on macOS.

#### Scenario: A test helper copied inside
- **WHEN** a profile grants `read_only` on the test helper's directory and `read_write = ["<w>"]`, and the pane runs `cp <helper> <w>/e && <w>/e hi`
- **THEN** it prints `hi`

### Requirement: Network on macOS follows the measured modes
**ID**: pane-sandbox-network-on-macos-follows-the-measured-modes
On macOS `none` SHALL deny TCP, UDP and DNS; `client` SHALL allow TCP out, UDP out and DNS and deny listening; `server` SHALL add listening and accepting. In every mode a connect to any Unix socket path other than the DNS service's MUST fail, while `socket(AF_UNIX)` and `socketpair` succeed.

**Verified by**: `sandbox::network_follows_the_profile` on macOS, unit test `sandbox::macos::tests::no_unix_socket_is_allowed_but_dns`.

#### Scenario: DNS with none
- **WHEN** a `none` pane resolves a host name
- **THEN** the lookup fails

#### Scenario: UDP with client
- **WHEN** a `client` pane sends a UDP datagram to a test listener on 127.0.0.1
- **THEN** the listener receives it (the same as Linux)

### Requirement: Denials are tagged with the pane
**ID**: pane-sandbox-denials-are-tagged-with-the-pane
On macOS the profile's default deny SHALL carry the message `tilr-pane-<pane id>`, so each denial of the pane shows in `log stream` (sender `Sandbox`) with that tag, and an ordinary program SHALL cause no denial (writes to `/dev/dtracehelper` are allowed).

**Verified by**: `sandbox::denials_are_tagged_with_the_pane`.

#### Scenario: A denied read
- **WHEN** the test streams `log stream` with the predicate `sender == "Sandbox" AND eventMessage ENDSWITH "tilr-pane-<id>"` and the pane runs `cat <o>/f`, then `/usr/bin/true`
- **THEN** the stream has a `deny(1) file-read-data <o>/f` line and no line for `/dev/dtracehelper`

### Requirement: setuid programs do not run in a sandboxed pane
**ID**: pane-sandbox-setuid-programs-do-not-run-in-a-sandboxed-pane
On macOS a sandboxed pane MUST NOT run a setuid program (the kernel denies the exec in a sandbox); the pane SHALL keep running and README SHALL name this as a limit.

**Verified by**: `sandbox::setuid_programs_do_not_run_in_a_sandboxed_pane`.

#### Scenario: ps
- **WHEN** a sandboxed pane runs `/bin/ps`
- **THEN** it fails with `Operation not permitted` and the next command in the pane runs

### Requirement: The sandbox is tested on every supported macOS
**ID**: pane-sandbox-the-sandbox-is-tested-on-every-supported-macos
CI SHALL run every `sandbox::*` test and `reload::a_sandboxed_pane_stays_sandboxed_across_a_reload` on macOS 14, 15 and 26 in the merge queue, on release branches and in the nightly run on `main`.

**Verified by**: CI job `sandbox-macos` (matrix `macos-14`, `macos-15`, `macos-26`) in `.github/workflows/ci.yml`.

#### Scenario: Merge queue
- **WHEN** a pull request enters the merge queue
- **THEN** the `sandbox-macos` job runs on all three runners and the merge waits for them
