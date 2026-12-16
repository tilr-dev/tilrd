## Why

`tilr attach` reset its reconnect backoff and attempt counter as soon as it had sent `Subscribe` on a new
connection. A server that accepts the connection and drops it on `Subscribe` was retried every 0.1 s, and a
failed replay or subscribe send did not double the wait or count the attempt, unlike the backoff of
"Reconnect while attached".

## What Changes

- A reconnect attempt succeeds only when the server sends the first frame of the pane on the new connection
  (its answer to the subscription). A loss before it, including a failed replay or subscribe send, is a failed
  attempt: the status line shows the attempt number and the next wait doubles from 0.1 s up to 2 s.
- The backoff and the attempt counter reset only on that first frame.

## Impact

- Code: `crates/tilr/src/attach.rs`.
- Tests: `client::a_server_closing_on_subscribe_is_retried_with_backoff`.
- Docs: README "Disconnects", USE_CASES.md.
