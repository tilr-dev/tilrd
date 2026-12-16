## ADDED Requirements

### Requirement: Bus runtime executable for Rust tests
**ID**: itest-port-stand-bus-runtime-executable-for-rust-tests
The dt stand SHALL build the `tilr-bus` example `test_runtime` and provide it
at both Rust test lookup paths without mounting the Cargo target cache.

**Verified by:** `itests/tests/test_build.py` and the bus runtime tests run by dt.

#### Scenario: Bus tests launch the runtime example in dt
- **WHEN** dt runs Rust tests that launch the bus runtime example
- **THEN** the `tilr-bus` tests can execute it at `/out/examples/test_runtime`
- **AND** the `tilrd` tests can execute it at `/target/debug/examples/test_runtime` beside the daemon
