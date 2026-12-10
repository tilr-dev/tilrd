## Why

A valid Hello with a stable client identity can wait on pane input probes.
Requests received during that wait were refused as if Hello had never arrived.

## What Changes

- Queue packets per connection while pane probes delay HelloAck.
- Process queued packets in arrival order after sending HelloAck.
- Bound the queue by packet count and payload size.

## Impact

- Affected specs: protocol.
- Affected code: tilrd supervisor and input delivery integration tests.
