# test-server-cleanup-stand Specification

## Purpose
Define the developer stand that checks whether test-owned tilrd servers remain
after their test process receives a signal or reaches a controlled timeout.

## Requirements

### Requirement: Deterministic interrupted-test stand
**ID**: test-server-cleanup-stand-deterministic-interrupted-test-stand
The test-server cleanup stand SHALL start a test-owned tilrd and wait for its
confirmed ready event before interrupting the test process. It SHALL provide
separate signal and timeout cases without sleeps or repeated runs for ordering.

**Verified by**: `scripts/test_server_cleanup_stand_selftest.py::CleanupStandTest` and `scripts/test_server_cleanup_stand_selftest.py::ReadyEventTest` and a real
`scripts/test_server_cleanup_stand.py` run.

#### Scenario: Signal after ready
- **WHEN** the stand receives the ready event and server PID
- **THEN** it signals the test process and checks whether that server remains

#### Scenario: Ready message is split across pipe reads
- **WHEN** the fixture's ready line arrives in fragments, including a split within its PID
- **THEN** the stand waits for the complete newline-terminated message and checks the full PID

#### Scenario: Controlled timeout after ready
- **WHEN** the stand receives the ready event and server PID
- **THEN** it triggers a process wait timeout, terminates the test process, and checks whether that server remains

### Requirement: Owned process accounting and cleanup
**ID**: test-server-cleanup-stand-owned-process-accounting-and-cleanup
The stand SHALL check each owned server PID and, on macOS, compare it with
`pgrep -f target/debug/tilrd`. It SHALL terminate its process group and reap
the fixture on failure, including before readiness. Success SHALL require an
OS exit event; unavailable watchers SHALL fail explicitly. After process
cleanup it SHALL remove its fixture directory and sockets.

**Verified by**: `scripts/test_server_cleanup_stand_selftest.py::CleanupStandTest` and `scripts/test_server_cleanup_stand_selftest.py::ReadyEventTest` and `scripts/test_server_cleanup_stand_selftest.py::ExitEventTest` and a real
`scripts/test_server_cleanup_stand.py` run.

#### Scenario: A test server survives interruption
- **WHEN** a stand-owned server remains after the interrupted test exits
- **THEN** the stand reports failure and removes that server before exiting

#### Scenario: A test server exits with its test process
- **WHEN** the stand-owned server exits after its test process is interrupted
- **THEN** the signal and timeout checks both pass

#### Scenario: A check fails
- **WHEN** the stand cannot complete a process check
- **THEN** it still removes its test process and server

#### Scenario: Readiness fails
- **WHEN** a test-owned server starts but no valid ready message arrives
- **THEN** the stand terminates that server through its owned process group

#### Scenario: Server shutdown completes after test exit
- **WHEN** the interrupted test has exited and its server is still shutting down
- **THEN** the stand waits for that exact server's exit event and passes when it arrives
- **AND** a 30-second failure deadline bounds reporting a survivor, without sleeps or PID polling

#### Scenario: Exit watcher unavailable
- **WHEN** the OS cannot register a watcher for the ready server PID
- **THEN** the stand reports an explicit error and cleans its owned process group

#### Scenario: The stand receives SIGTERM
- **WHEN** SIGTERM interrupts the stand while it is checking a ready server
- **THEN** it removes its owned process group, reaps the fixture, and exits with status 143

#### Scenario: Interrupted fixture leaves filesystem artifacts
- **WHEN** interruption prevents the fixture from running its destructors
- **THEN** the stand removes its owned scratch directory, notification socket and runtime sockets after terminating its processes

#### Scenario: Ready PID has already disappeared
- **WHEN** the reported ready PID disappears before process-group validation
- **THEN** the stand reports "ready PID N is not alive" and cleans its owned process group

### Requirement: Cleanup stand bounds each startup step
**ID**: test-server-cleanup-stand-cleanup-stand-bounds-each-startup-step
The cleanup stand SHALL allow the fixture 30 seconds for each startup step
before its ready message. Only a new progress marker (`started`, `copied`,
`server ready`) SHALL restart that bound; other output SHALL NOT extend it.

**Verified by**: `scripts/test_server_cleanup_stand_selftest.py::ReadyEventTest::test_a_slow_start_with_progress_is_not_a_missing_ready` and `scripts/test_server_cleanup_stand_selftest.py::ReadyEventTest::test_repeated_progress_and_logs_do_not_mask_a_stall` and `scripts/test_server_cleanup_stand_selftest.py::ReadyEventTest::test_silence_is_not_a_ready`.

#### Scenario: A slow start with progress is not a missing ready
- **WHEN** each startup step reports its marker within 30 seconds but the whole start takes longer
- **THEN** the stand accepts the ready message

#### Scenario: Other output does not extend the bound
- **WHEN** a marker repeats or the fixture writes other output
- **THEN** the 30-second bound of the current step continues

#### Scenario: Silence before ready fails
- **WHEN** no fixture progress arrives for 30 seconds before the ready message
- **THEN** the stand fails with "no fixture progress for 30 seconds before READY"
