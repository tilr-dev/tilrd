# Show a surviving foreground command in the pane title

## Why

In `cat big.log | less`, the shell can reap `cat` while the user is still reading
the file. Looking up only the group leader then leaves `?` in the pane title.

## What Changes

- Prefer the live foreground leader and look for another live member of the
  same group when the leader exits, including before the shell reaps it.
- Keep the process name fallback for unreadable arguments and a lone zombie
  leader. Show `?` when the group is empty.

## Capabilities

### Modified Capabilities

- `panes`: The pane process title follows the pane.

## Impact

The pane title in process listings changes on Linux and macOS. The pane
process consults group membership only on the fallback path.
