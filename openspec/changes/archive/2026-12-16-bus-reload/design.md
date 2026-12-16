# Decisions

## Keep the supervisor envelope compatible

`supervisor-state 3` already carries instance descriptors. Add an optional versioned
broker snapshot to it. An earlier writer of version 3 supplied no snapshot, so the
reader uses the persistent file alone in that case. Reject an unknown snapshot
version. Require a successor to advertise `bus-state 1` so it cannot silently discard
the snapshot. A pre-bus writer checks supervisor state first and refuses version 3
before closing any connections.

## Keep the two kinds of deadlines separate

An explicit revocation can end a whole family. A renewal supersedes one token and
its attenuations while leaving the new token usable. Keep separate maps of ID to
absolute Unix milliseconds and merge each with the persistent file by maximum
deadline. Reload neither grants a fresh lifetime nor shortens a denial. An
unreadable file still fails closed. Clients supply their own credentials again.

## Private wire types

The pane link and reload state belong to `tilrd.internal.v1` in
`crates/tilrd/proto/internal.proto`. Preserve the wire numbers so a pane process
that cannot reload can keep talking to its provider.
