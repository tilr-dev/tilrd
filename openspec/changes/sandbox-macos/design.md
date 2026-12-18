# Design: Sandboxed panes on macOS

Shared design: `openspec/design/unified-bus.md` §S10 (probe, accepted risk, where it is applied,
reload, profile generation, start-up check, cleanup), with §S6-S9 from `sandbox-linux`'s
`sandbox/mod.rs`. This change's part follows. Where this file and §S10 differ, this file
holds: it folds in the pty probe (macOS 26.6.2, arm64, SIP on, normal user, no sudo), and the
statements of §S10 it overrides are listed under "Corrections for the shared design".

## Decisions

- **The `Platform` of `sandbox-linux`.** `macos.rs` implements the trait of `sandbox/mod.rs`;
  `apply_in_child` is not used on macOS (the child execs `sandbox-exec`, S10).
- **CI filter by name.** The job runs `cargo nextest run --features tilrd/failpoints -E
  'test(/^sandbox::/) | test(=reload::a_sandboxed_pane_stays_sandboxed_across_a_reload)'`;
  before `bus-reload` the second part matches nothing.
- **Shared requirements on macOS.** The requirements of `sandbox-linux` that also name macOS
  (feature check, Unix sockets, `sandbox-exec-missing`) are verified here by the same tests on
  the three runners. One shared scenario cannot pass on macOS, see "A binary made inside".

## The pty probe: what it confirmed

Seatbelt through `/usr/bin/sandbox-exec -f <profile> -D NAME=VALUE…`, exec'd by the shell child
after `setsid`/`TIOCSCTTY`, stays the mechanism. Under the profile below the whole tty matrix
passes on the inherited pty and on a pty opened inside (`tcsetattr`, `TIOCSWINSZ`, `TIOCGETD`,
`tcgetpgrp`/`tcsetpgrp`, `TIOCSCTTY`, `open("/dev/tty")`, `posix_openpt`); a login zsh with job
control, raw mode, vim, less, Claude Code and `script` inside work. Dropping `file-ioctl` on the
tty reproduces the App Sandbox failures exactly, so `file-ioctl` on the slave is the one rule
that matters. Files made inside get no quarantine. Cost: about 6 ms per spawn, nothing
measurable at runtime. App Sandbox (broken tty without an SBPL exception, quarantine, container
`HOME`/`TMPDIR`, undeletable containers, a signed helper per profile), a VM or container, and
Endpoint Security stay rejected.

## Profile rules (changes to §S10)

### The terminal: the pane's own tty only

The profile grants read, write and `file-ioctl` on `/dev/tty`, `/dev/ptmx` and
`(literal (param "TTY"))`, where `TTY` is the path of the pane's slave (known in the child before
the exec), plus `(require-all (regex #"^/dev/ttys[0-9]+$") (extension "com.apple.sandbox.pty"))`
for ptys opened inside (tmux, `script`, `expect`). It never grants a rule over all `/dev/ttys*`.

Why: every tty slave of a user's terminals is owned by that user, so a rule over all of them
lets a sandboxed process open another terminal of the user (an unsandboxed pane, a Terminal
window) and read what is typed there, passwords included. The probe did exactly that with the
§S10 rule and got the keystrokes; with the rule above the open fails with `EPERM` and
everything else keeps working. Apple's `application.sb` and Codex use the same extension rule.

### Always-allowed additions

- `file-write*` on `/dev/dtracehelper` (read only, as in §S10, makes every process log a denial).
- `(deny default (with message (param "TAG")))` with `TAG = tilr-pane-<pane id>` (see "Violations").
- The defense-in-depth deny on the state, runtime and configuration directories also covers
  `process-exec`.
- Parameter names: `TAG`, `TTY`, `TMP`, `TRAMPOLINE`, `RO_<n>`, `RW_<n>`, `EX_<n>`, `LIB_<n>`,
  `DENY_<n>`. Only these names and fixed text appear in `profile.sb`.

### Network, as measured

| | `none` | `client` | `server` |
|---|---|---|---|
| TCP connect (loopback, internet) | denied | allowed | allowed |
| DNS (`com.apple.dnssd.service` + the mDNSResponder socket) | fails | works | works |
| UDP `sendto` | denied | allowed | allowed |
| TCP listen and accept | denied | denied | allowed |
| connect to any other Unix socket path | denied | denied | denied |
| `socket(AF_UNIX)`, `socketpair` | succeed | succeed | succeed |

`client` uses `(remote ip)`, which lets UDP out, the same as Linux (working default, Q2).
`(remote tcp)` would block UDP while DNS keeps working. On macOS `socket(AF_UNIX)` succeeds;
what is denied is `connect`/`bind` to a path, so the tests check `connect`, not `socket()`.

What SBPL can express: nothing, everything out, TCP only, loopback only (`localhost:*`), one port
or `*:port`, and bind/accept on any port, loopback or one port. What it cannot: a particular
remote IP, a CIDR, a host name, LAN only, or a per-domain rule (`sandbox-exec` refuses any host
but `*` or `localhost`). Per-domain filtering needs a proxy on a loopback port, which is out of
scope (the owner chose three modes).

## No nesting

Seatbelt cannot be applied in a process that is already sandboxed: `sandbox_apply` returns
`EPERM`, in both directions.

- **tilrd sandboxed itself** (started under another tool's sandbox): the start-up probe profile
  fails to apply, so `sandbox` is absent from `server.info.features` (fail closed, as for a
  missing `sandbox-exec`). The log line gives the reason: `sandbox: sandbox-exec: sandbox_apply:
  Operation not permitted (tilrd itself runs in a sandbox)`.
- **Tools inside a sandboxed pane** that bring their own Seatbelt sandbox (Claude Code's sandbox
  mode, Codex, Bazel's darwin-sandbox, SwiftPM, Nix) cannot start it. A documented limit
  (working default, Q1): run them with their own sandbox off; the pane is already the boundary.
- **Tests** run from inside a sandboxed agent hit the same `EPERM`. CI runners are not
  sandboxed, so CI is not affected.

## A binary made inside

The `sandbox-linux` scenario copies `/bin/echo` into `<w>` and runs it. On macOS that cannot pass:
launch constraints kill a copied Apple platform binary (`Killed: 9`), also outside any sandbox.
On macOS the scenario copies a helper binary the test build produced (granted `read_only`) into
`<w>` and runs it from there; a script made inside runs as `./t.sh` as on Linux. A binary
compiled inside with `cc` also runs, but only where a toolchain is granted (Q7).

## Violations

The kernel logs each denial as `Sandbox: <proc>(<pid>) deny(1) <operation> <path>`, sender
`Sandbox`; with the tagged default deny the tag is the last line of `eventMessage`. Denials are
seen only live: `log stream` shows them, `log show` afterwards did not. `log stream` works for
the normal user without sudo; in zsh `log` is a builtin, so the command is `/usr/bin/log`.

- **Tests:** start `/usr/bin/log stream --style ndjson --predicate 'sender == "Sandbox" AND
  eventMessage ENDSWITH "tilr-pane-<id>"'` before the action and assert on the denial line; never
  rely on `log show`. Stderr's `Operation not permitted` is kept as the plain assertion.
- **The user:** the program prints `Operation not permitted`; README documents the `log stream`
  command with the pane's tag (working default, Q3), and `profile.sb` plus the `-D` values make a
  denial reproducible.

## Behaviour notes

- **setuid programs** (`ps`, `sudo`, `su`, `top`) never run in a sandboxed pane: the kernel denies
  a setuid exec in any sandbox (`forbidden-exec-sugid`). Linux's `NO_NEW_PRIVS` runs them
  without the privilege instead; on both there is no privilege gain, the message differs.
- **Metadata** (`file-read-metadata`) is allowed everywhere, because many programs need it: names,
  sizes and times of ungranted paths can be seen, their contents cannot. "Neither readable nor
  writable" in the shared contract means contents; Linux `stat` outside the grants works too.
- **Signals and processes:** `(target same-sandbox)` limits signals and `process-info*` to the
  pane's own tree; another pane with the same profile cannot be signalled. macOS always has
  signal scoping, so there is no warning case as on Landlock ABI 4-5.
- **`path_helper`:** a login zsh sources `/etc/zprofile`, which runs `path_helper` and puts the
  `executables` directories after `/usr/bin`. The `PATH` tilrd passes is as S6 says; the shell
  reorders it (working default, Q5).
- **History and rc files:** zsh needs a writable `HISTFILE`, or it prints `locking failed`;
  `~/.zshrc` and `~/.zprofile` are skipped silently unless granted (Q4).
- **Developer tools:** the `/usr/bin` shims for `git`, `clang`, `make` go to Xcode or the
  Command Line Tools and fail unless the toolchain and the files the shims read are granted (Q7).
- **Claude Code** ignores `TMPDIR` and needs `CLAUDE_CODE_TMPDIR=$TMPDIR` in the profile's
  `[env]`; without login it needs nothing more. Login, the Keychain and Go TLS need Mach services
  that are not granted (Q6).
- **The pane's `cwd`** must be under a grant or `TMPDIR`; outside, many programs fail at start
  (`Can't read the current directory`) (Q8).
- Harmless: `confstr(DARWIN_USER_TEMP_DIR)` fails (`com.apple.bsd.dirhelper` is not granted);
  with `TMPDIR` set nothing breaks.

## Open questions

Not decided here; the owner answers. "Working default" marks what the text of this change
assumes until then.

- **Q1. Tools that sandbox themselves inside a pane.** (a) Document it: run them with their own
  sandbox off; (b) a profile key that skips the tilr sandbox for such tools (turns it off);
  (c) set `TILR_SANDBOXED=1` so tools can detect it. Recommended: (a), (c) later if a tool asks.
  Working default: (a).
- **Q2. UDP with `client`.** (a) Parity with Linux: UDP allowed (`(remote ip)`); (b) TCP only on
  macOS (`(remote tcp)`): stricter, breaks QUIC, NTP and custom UDP. Recommended: (a).
  Working default: (a), as §S10 already writes `(remote ip)`.
- **Q3. How violations reach the user.** (a) README: the `log stream` command with the pane's tag;
  (b) tilrd runs one `log stream` and writes the denials into the server log (rate-limited);
  (c) also the last N denials in `pane.info`. Recommended: (a) now, (b) later. Working default: (a).
- **Q4. Shell history and rc files.** (a) The server sets `HISTFILE=$TMPDIR/.zsh_history` by
  default (per-pane history, removed with the pane); (b) leave it to the profile (`[env]
  HISTFILE`, a grant on the history file); (c) grant `~/.zsh_history` read-write by default.
  Recommended: (b), with (a) as the server default when the profile does not set `HISTFILE`.
  Working default: (b) without a server default, since S6 sets no `HISTFILE`.
- **Q5. Login shell and `path_helper`.** (a) Accept and document; (b) start the shell non-login
  inside a sandbox; (c) keep login and set `PATH` again from an rc in a `ZDOTDIR` under `TMPDIR`.
  Recommended: (a). Working default: (a), since S6 starts the login shell as `-<shell>`.
- **Q6. Keychain, trustd and other Mach services.** (a) None beyond opendirectoryd and DNS, tokens
  through `[sandbox] env`; (b) a fixed opt-in list behind a profile key (for example
  `services = ["keychain", "trustd"]`); (c) a raw SBPL escape hatch (breaks "paths only as
  parameters"). Recommended: (a) first, then (b) for named services after measuring what Claude
  Code needs to log in. Working default: (a), as §S10 grants only those two.
- **Q7. Developer tools.** (a) Nothing by default; the profile grants `/Applications/Xcode.app`
  or `/Library/Developer/CommandLineTools`, and tilrd always adds the two files the shims read
  (`/Library/Preferences/com.apple.dt.Xcode.plist`, `/private/var/db/xcode_select_link`);
  (b) a `developer_tools = true` key. Recommended: (a). Working default: nothing granted and
  neither file added (the shims fail unless the profile grants the toolchain and both files).
- **Q8. A `cwd` outside the grants** (from the probe's list of corrections, not one of its
  questions). (a) Refuse the pane with `create pane: sandbox: `; (b) start it in `TMPDIR`.
  No recommendation in the probe. Working default: none; the pane starts where asked.

## Corrections for the shared design

Statements of `unified-bus.md` §S10 (and S5/S6 where S10 builds on them) that the pty probe
contradicts, for a later change of the shared design:

1. "`(allow file-read* file-write* file-ioctl (literal "/dev/tty") (literal "/dev/ptmx") (regex #"^/dev/ttys[0-9]+$"))`"
   → grant the pane's own slave `(literal (param "TTY"))` plus `(require-all (regex …)
   (extension "com.apple.sandbox.pty"))`; the regex alone lets a pane read the user's other
   terminals.
2. "read on … `/dev/dtracehelper`" → read and write; read only logs a denial for every process.
3. "`(version 1) (deny default)`" → `(deny default (with message (param "TAG")))`, tag
   `tilr-pane-<id>`, to filter the pane's denials in `log stream`.
4. "lines 952-958 allow read/write on `/dev/ttys*`" → `application.sb` allows read/write on
   `/dev/ttys*` only together with the `com.apple.sandbox.pty` extension (lines 954-958).
5. "names `RO_<n>`, `RW_<n>`, `EX_<n>`, `DENY_<n>`" → also `TAG`, `TTY`, `TMP`, `TRAMPOLINE` and
   `LIB_<n>` for the libraries of `executables`.
6. "`(deny file-read* file-write* network-outbound (subpath (param "DENY_n")))`" → also
   `process-exec`.
7. "`ps` is denied" (given against App Sandbox) → `ps` is denied under Seatbelt too: any setuid
   exec is denied in a sandbox.
8. "a fixed probe profile applies to `/usr/bin/true` within 2 s" → also fails, with `EPERM`, when
   tilrd itself runs in a sandbox (Seatbelt does not nest); the log line and README say so.
9. "Chromium, Claude Code, Codex CLI and Bazel rely on it" → add that none of them can nest:
   tools with their own Seatbelt sandbox cannot start it in a sandboxed pane.
10. S6 "`PATH` default: the `executables`' directories, then `/usr/bin:/bin:/usr/sbin:/sbin`"
    → on macOS a login zsh reorders it through `path_helper`; the order holds only as passed.
11. S5 "read+write on … `/dev/pts`" (Linux) → the same cross-terminal read applies to every
    `/dev/pts/N` of the user; the Linux rule needs the same narrowing (not measured on Linux).

## Reload and reconnect

S10 "Reload": unchanged pane argv; the sandbox is the kernel's; the trampoline path is used only
at spawn. `TTY` and `TAG` are fixed at spawn and need nothing at reload.

## Backpressure

None new.
