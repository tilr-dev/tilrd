# Proposal: Sandboxed panes on macOS

Зависит от: sandbox-linux (merges after it; tasks 1.1 and 1.2 may be written at once)

Стартует после: bus-broker-core (tasks 1.1, 1.2 need nothing of the server); мержится после: sandbox-linux

Владеет: `crates/tilrd/src/sandbox/macos.rs`, the `tilrd sandbox-shell` subcommand (appended to
`crates/tilrd/src/main.rs`), the macOS branch of the sandbox hook in `pty.rs` (after
`sandbox-linux`), failpoint `sandbox-exec-missing`, the CI job `sandbox-macos` in
`.github/workflows/ci.yml`, the macOS part of README "Sandboxed panes".

## Why

Owner's decision of 2026-11-17 (`openspec/design/unified-bus.md` §S10, O3):
Seatbelt with a generated deny-default profile after the probe; the deprecated `sandbox-exec`
is an accepted risk, caught by CI on macOS 14, 15 and 26.

The pty probe (macOS 26.6.2) confirmed Seatbelt and found what §S10 has to change: its tty rule
over all `/dev/ttys*` lets a sandboxed pane read another terminal of the user; Seatbelt does not
nest; a copied system binary cannot run on macOS at all; denials are visible only live in
`log stream`. design.md folds these in and lists the corrections for the shared design.

## What Changes

- SBPL profile generation with fixed rules and `(param …)` only (S10), with the corrections of
  design.md: only the pane's own tty (a `TTY` parameter) plus ptys opened inside, never a rule
  over all `/dev/ttys*`; write on `/dev/dtracehelper`; the default deny tagged
  `tilr-pane-<pane id>`.
- `executables` resolution with Mach-O load commands and `#!` interpreters (S10).
- Spawn through `sandbox-exec` and the `tilrd sandbox-shell` trampoline with a ready pipe;
  start-up check; fail closed (S7, S10), also when tilrd itself runs in a sandbox (no nesting).
- Network per mode as measured (design.md); on macOS the "binary made inside" check uses a
  binary the test built.
- Documented limits: no nested Seatbelt for tools inside a pane, setuid programs do not run,
  metadata of ungranted paths is visible, `path_helper` reorders a login shell's `PATH`.
- CI job `sandbox-macos` (`macos-14`, `macos-15`, `macos-26`) in the merge queue, release
  branches and nightly, running every `sandbox::*` test and
  `reload::a_sandboxed_pane_stays_sandboxed_across_a_reload` (the latter once `bus-reload`
  added it).

## Capabilities

### New Capabilities
- `pane-sandbox`: the macOS profile carries paths as parameters only; a pane reaches only its
  own terminal; no sandbox when the server itself is sandboxed; a pane's program cannot start
  its own Seatbelt sandbox; a binary made inside is a non-platform binary; network per measured
  mode; denials tagged with the pane; setuid programs do not run; the sandbox is tested on
  every supported macOS.

## Non-goals

- App Sandbox, a signed helper, a `DYLD_INSERT_LIBRARIES` interposer, a VM or container,
  Endpoint Security (S10 and the pty probe, rejected).
- Nested sandboxes; network rules per host, CIDR or domain (SBPL cannot express them; a proxy
  is out of scope); Mach services beyond directory lookups and DNS (open question Q6).
- Deciding the open questions Q1-Q8 of design.md; editing the shared design (a later change
  applies "Corrections for the shared design").

## Impact

`sandbox/macos.rs`, `main.rs`, `pty.rs`, `fail.rs`, `ci.yml`, README. Feature `sandbox` on
macOS. Reload: the Seatbelt sandbox is attached to the shell's processes and inherited; the
pane process is not sandboxed; nothing new crosses (S10). Nothing released from `main` (O5).
