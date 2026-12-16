## ADDED Requirements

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
