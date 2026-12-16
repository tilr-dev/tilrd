## Why

A client's numbered input is deduplicated per `client_id` and pane. A new client process that reuses an earlier process's `client_id`, with an empty outbox, while the pane has accepted more input than it has applied, numbers its input from the applied counter; the pane takes that input for duplicates and drops it without an error. Reusing a `client_id` across processes was never meant to work, but neither the spec nor the README says so.

## What Changes

- State in the bus spec that a `client_id` lives for one run of a client process and that reusing it in another process is not supported.
- Document the same limit in the README, including the `client_id` override of `tilr-driver` and the possible silent loss of input.
- No code or wire change.

## Impact

- Affected specs: bus-terminal
- Affected docs: README.md
