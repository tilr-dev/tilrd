## Why

OS launch admission can consume the whole probe budget. The test stand
already distinguishes that delay for format queries. A subsequent resume
check can hit the same delay.

## What Changes

- Apply the same explicit test opt-in to both kinds of compatibility probe.
- Keep ordinary checks and production builds on their existing deadlines.
- Exercise slow launches and stalled execution separately.

## Impact

Only opted-in failpoint fixtures need to acknowledge startup before answering
a resume check. No command, wire format or production timeout changes.
