# Describe the order of a watched save's change and acknowledgement as server behaviour

## Why

The files scenario about a change arriving before the save acknowledgement describes how the test is built (it holds the save and retains the notification) rather than what the server guarantees. A specification states the observable contract.

## What Changes

- Reword the scenario of "Protocol saves are one change, and watches can stop": a watched save's `FsChanged` MODIFY and its `FsAck` may arrive in either order, and the client receives both.
- Reword the matching row of `USE_CASES.md` the same way.

## Impact

Specification and `USE_CASES.md` wording only. No protocol, code or test change.
