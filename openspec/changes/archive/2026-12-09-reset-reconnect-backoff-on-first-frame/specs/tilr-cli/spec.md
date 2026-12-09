## ADDED Requirements

### Requirement: Reconnect backoff reset
**ID**: tilr-cli-reconnect-backoff-reset
A reconnect attempt of an attached client SHALL succeed only when the server sends the first `Frame` of the pane on the new connection, its answer to the subscription. A loss of the connection before it, including a failed send of replayed input or of the subscription, SHALL count as a failed attempt. The wait before the next attempt and the attempt counter SHALL reset only on that first `Frame`.

**Verified by**: `client::a_server_closing_on_subscribe_is_retried_with_backoff`.

#### Scenario: Server closes on Subscribe
- **WHEN** after a reconnect the server lists the pane and then closes the connection on `Subscribe` without a frame, several times in a row
- **THEN** each loss shows the error and the attempt number on the status line, the attempt number grows, and the waits before the next attempts are 0.1 s, 0.2 s, 0.4 s and so on up to 2 s

#### Scenario: Reset on the first frame
- **WHEN** a reconnect attempt receives the first frame of the pane
- **THEN** the attempt counter restarts and the next loss is retried after 0.1 s
