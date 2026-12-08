## Why

The server kept its secrets (access token, bus root key, revocations, Cloud link) in files it
trusted without looking at their mode, and it repaired the mode of the state and default runtime
directories silently while a non-default socket's directory kept whatever mode it had. A token
file or a directory open to others is a fault the user should hear about, as ssh does with
`StrictModes`: refuse, say what is wrong and the command that fixes it, and never change the
user's files.

## What changes

- The secret files `token`, `bus-root.key`, `bus-revoked` and `cloud.json` are opened without
  following a link and judged by the opened descriptor: a regular file of the server's user with
  no group or other bits. Else they are refused with the path, the mode found, 0600 and
  `chmod 600 <path>`.
- The state, runtime and socket directories (any socket path) are checked at start and when a
  reload checks its successor: an existing one must be a real directory of the user's, 0700; a
  missing one is made 0700. Was: an existing state directory and the default runtime directory
  were set to 0700. Now: refused and left as they are.
- `strict_modes = false` in `server.toml` (default true) turns only the "directory open to other
  users" refusal into a warning.
- A socket path in a shared directory (world-writable and sticky) is served at
  `<dir>/tilr-<uid>/<name>`, by `tilrd` and `tilr` alike.

## Impact

- `daemon-lifecycle`: runtime directory and socket modes, the state directory (renamed), a new
  requirement for the shared directory.
- `access-control`: secret files, `strict_modes`.
- `bus-acl`: the root key and the revocation file open to others are refused.
- `cloud-tunnels`: `tilrd cloud status` with a link file that is refused.
