# Integration test port stand

## Purpose
Reproduce an already occupied default TCP port in a selected case's network namespace.

Verified by `itests/tests/test_port_stand.py`, including a subprocess running the real
UC-033 entry point, and paired dt runs with and without the stand.

## Requirements

### Requirement: Explicit case-local occupied port
**ID**: itest-port-stand-explicit-case-local-occupied-port
The integration runner SHALL accept `dt --occupy-port-for MODULE:FUNCTION` for one exact
selected scenario id. Before invoking that case it SHALL bind and listen on
127.0.0.1:7890 in the case process, keep the socket open throughout the case and close
it on success or failure. It SHALL log activation. It SHALL NOT use sleeps, retries,
or increased timeouts to establish readiness, or change the case's result.

**Verified by**: `itests/tests/test_port_stand.py::PortStandTest`.

#### Scenario: Reproduce uc_033's bind failure
- **WHEN** the stand targets `uc_033:a_tilrd_tilr_starts_goes_on_without_the_taken_port`
- **THEN** its initial bind to 7890 fails with EADDRINUSE and the report remains FAIL
- **AND** dt exits nonzero

#### Scenario: Normal and other cases
- **WHEN** the option is omitted, or another case runs alongside the target
- **THEN** the runner creates no listener for that case

#### Scenario: Invalid selection
- **WHEN** the target is unknown, excluded by the filter, or scenarios are excluded
- **THEN** the runner rejects the option before running tests

#### Scenario: Setup cannot bind
- **WHEN** 7890 is already occupied before stand setup
- **THEN** setup fails visibly rather than treating an unrelated listener as its holder

### Requirement: Shared Cargo target source freshness
**ID**: itest-port-stand-shared-cargo-target-source-freshness
The stand SHALL serialize access to each shared Cargo target directory and make
content-changed source files, including protocol generator inputs, newer than the
cached build outputs before invoking the wrapped command. Source digest records
SHALL certify only successful commands. Before a command can partially change
artifacts, prior records SHALL be invalidated. The wrapper SHALL preserve the
command's exit status.

**Verified by**: `itests/tests/test_fresh.py::FreshTest`.

#### Scenario: Failed build before the next target is built
- **GIVEN** both target directories contain artifacts from an older protocol
- **WHEN** a changed protocol is presented with old source mtimes and the command fails before rebuilding the next target
- **AND** the same changed source tree is mounted again with old mtimes
- **THEN** the next invocation refreshes the source mtimes and regenerates the next target's protocol code

#### Scenario: Successful unchanged build
- **WHEN** the same content is presented after a successful build
- **THEN** the wrapper retains the successful digests and does not touch unchanged files

#### Scenario: Missing source digest record
- **WHEN** a target has no successful source digest record
- **THEN** all current source files are refreshed before the command runs

### Requirement: Repository fixtures for Rust tests
**ID**: itest-port-stand-repository-fixtures-for-rust-tests
The dt stand SHALL include the repository fixtures needed by its enabled release
and Linux script Rust tests in both build and runtime source snapshots at the
compiled workspace path. The runtime SHALL provide Python, Git and `shasum` so
these tests run without Docker or release credentials.

**Verified by**: `release::publishing_uploads_the_archive_and_its_checksum_before_latest` and `linux_script::parallel_worktrees_keep_their_linux_build_outputs`.

#### Scenario: Release fixtures run in dt
- **WHEN** dt runs the Rust `release` suite
- **THEN** the tests can read their scripts and repository configuration
- **AND** the snapshot includes release workflows and their build-version helper,
  tracked Cargo configuration and Git ignore rules, AGENTS.md, README.md and USE_CASES.md
- **AND** the release fixtures can create and verify archive checksums

#### Scenario: Linux worktree fixture runs in dt
- **WHEN** dt runs `linux_script::parallel_worktrees_keep_their_linux_build_outputs`
- **THEN** the Python regression fixture and its shell scripts are present
- **AND** its controlled Docker substitute verifies isolated worktree build outputs

### Requirement: Build-script output for Rust tests
**ID**: itest-port-stand-build-script-output-for-rust-tests
The dt stand SHALL export the Rust test build's Cargo build-script stdout and
restore it at compile-time paths in each Rust runtime, independently of the
shared Cargo target cache, at the stdout path of the Cargo version that built it.

**Verified by:** `tilr/build_script::every_watched_file_exists_and_the_git_head_is_watched`
and `tilrd/build_script::every_watched_file_exists_and_the_git_head_is_watched`
and `itests/tests/test_build.py` via `./itests/dt --only rust --filter build_script`.

#### Scenario: Build-script tests run in a separate runtime
- **WHEN** dt runs the `tilr` and `tilrd` build-script tests
- **THEN** each test can read the actual Cargo stdout at its compiled path: `OUT_DIR/../run/stdout` for a build on Cargo 1.100 or newer, `OUT_DIR/../output` on older Cargo
- **AND** both tests validate the build script's watched paths without missing-file failures

#### Scenario: Cargo reuses a cached build-script result
- **WHEN** Cargo reports a cached build-script result during the Rust test build
- **THEN** dt exports that result's saved stdout into the build snapshot
- **AND** the Rust runtime reads it without mounting the build cache

### Requirement: Complete release regression runtime dependencies
**ID**: itest-port-stand-complete-release-regression-runtime-dependencies
The dt stand SHALL include `.github/workflows/release-upstream.yml`,
`.github/workflows/spec-change.yml` and `.config/nextest.toml` in its filtered
source snapshot. Rust test runtimes SHALL provide the compiler from the pinned
Rust build image and a native linker so release-key validation runs in dt.

#### Scenario: Release configuration is available in the snapshot
- **WHEN** dt runs the Rust release regression tests
- **THEN** they can read the upstream-release and spec-change workflows and nextest configuration at their compile-time repository paths

#### Scenario: Release-key validation compiles its build script
- **WHEN** dt runs the release-key build-script regression
- **THEN** rustc compiles the build script and links an executable in the Rust runtime
- **AND** the test checks release and debug key acceptance without skipping validation

**Verified by:** `tilrd/release::release_upstream_workflow_is_trusted`,
`tilrd/release::the_spec_change_check_compares_main_with_the_test_merge`,
`tilrd/release::the_quick_profile_skips_only_existing_tests` and
`tilrd/build_script::release_builds_cannot_trust_the_debug_fixture_key` via dt.

### Requirement: Complete integration report export
**ID**: itest-port-stand-complete-integration-report-export
The integration stand SHALL export the report after all selected cases finish,
including complete captured logs, report JSON, JUnit XML, a text summary and the
aggregate status, when the combined case logs are large. Report construction SHALL
preserve each case's result and log contents.
Captured log contents SHALL travel as files rather than GraphQL arguments or span
attributes. The exported directory SHALL remain valid after temporary report
source files are removed.

#### Scenario: Large aggregate logs
- **GIVEN** hundreds of completed cases with large captured logs
- **WHEN** the stand exports their report
- **THEN** all captured logs and report files are available in the exported directory
- **AND** the summary counts and aggregate status match the case results

### Requirement: Visible report export failures
**ID**: itest-port-stand-visible-report-export-failures
The dt test wrapper SHALL preserve Dagger's diagnostic output and return a nonzero
exit status when Dagger fails to export a report.

#### Scenario: Dagger writes its error to stdout
- **WHEN** Dagger writes a diagnostic to stdout and exits nonzero during report export
- **THEN** the diagnostic is visible in the calling job's log
- **AND** dt exits nonzero without claiming a completed report

### Requirement: Vendored crates in the source snapshot
**ID**: itest-port-stand-vendored-crates-in-the-source-snapshot
The dt stand SHALL include `vendor/` in its filtered source snapshot at the
compiled workspace path. That directory holds the patched crates that
`[patch.crates-io]` in `Cargo.toml` builds from, so the dt build compiles the same
dependencies as a checkout.

**Verified by:** the dt build stage (`cargo build --locked -p tilrd -p tilr`) run by
`./itests/dt --only rust --filter build_script`.

#### Scenario: The workspace patches crates.io from vendor/
- **WHEN** dt builds `tilrd` and `tilr` from the source snapshot
- **THEN** Cargo finds `libghostty-vt` and `libghostty-vt-sys` at their `vendor/` patch locations
- **AND** the build does not fail with `patch location ... does not contain packages matching`

### Requirement: Bus runtime executable for Rust tests
**ID**: itest-port-stand-bus-runtime-executable-for-rust-tests
The dt stand SHALL build the `tilr-bus` example `test_runtime` and provide it
at both Rust test lookup paths without mounting the Cargo target cache.

**Verified by:** `itests/tests/test_build.py` and the bus runtime tests run by dt.

#### Scenario: Bus tests launch the runtime example in dt
- **WHEN** dt runs Rust tests that launch the bus runtime example
- **THEN** the `tilr-bus` tests can execute it at `/out/examples/test_runtime`
- **AND** the `tilrd` tests can execute it at `/target/debug/examples/test_runtime` beside the daemon
