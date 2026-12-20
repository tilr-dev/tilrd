# Bus state across a reload

## Why

Reloading replaces the broker in place. Relying on the revocation file alone can
lose a decision still in memory. An outside participant needs to reconnect with its
current credential and find its panes without reviving an earlier credential.

## What Changes

- Hand revocations and renewal deadlines to the successor inside supervisor state 3.
- Advertise and check bus state 1. Keep the restart boundary for pre-bus servers.
- Move the pane link and reload schemas into `crates/tilrd/proto/internal.proto`
  while preserving field numbers and keeping private messages out of client schemas.

## Capabilities

### Modified Capabilities

- `reload`: broker state, successor compatibility and outside participants reconnecting.

## Impact

The server, pane provider and pane processes share internal types. No new public bus
method or client payload is required. Switching from a pre-bus build closes open
shells on restart.
