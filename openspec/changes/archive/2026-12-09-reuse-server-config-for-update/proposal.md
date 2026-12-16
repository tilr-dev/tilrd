## Why

A server started with --config could run its updater against a different channel because the child did not receive the selected configuration path.

## What Changes

- Reuse the running server configuration for tilr update.

## Impact

- Affected specs: update
