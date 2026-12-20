## Why

The shared clipboard identifies each published file by inode. If a third copy reuses the first copy's inode before the server handles the first request, the server can send the third copy to watchers of the first pane. The clipboard limit also requires a command-line flag on every launch.

## What Changes

- Verify the stored MIME type and SHA-256 of the content alongside the inode before forwarding a shim copy.
- **BREAKING** An old shim's request without SHA-256 now fails explicitly. Use the updated server's shims. The shared clipboard file remains readable across updates.
- Read `[clipboard] max_bytes` from `server.toml`, with `--clipboard-max` taking precedence. The default rises from 20 MiB to 64 MiB. To retain the old limit, set `max_bytes = "20MB"`.

## Capabilities

### Modified Capabilities

- `clipboard-host-events` governs the shim request and the effective copy and upload limit.

## Impact

Only the local host request changes. The client wire protocol stays at version 1 with no new feature flag. Reload reads the server configuration as usual and requires no new handover state.

## Non-goals

- Change the shared clipboard file format or persist a history of copies.
- Distinguish copies with identical inodes, MIME types and bytes.
