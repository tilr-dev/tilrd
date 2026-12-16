## Why

The dt Rust test containers omit the executable that bus integration tests launch.

## What Changes

- Build the `tilr-bus` example `test_runtime` and include it in the Rust build snapshot.
- Provide the executable at both lookup paths used by the Rust test runtimes.

## Impact

Affects the integration stand's Rust build and runtime containers.
