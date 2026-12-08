## ADDED Requirements

### Requirement: A client_id lives for one run of a client process
**ID**: bus-terminal-a-client-id-lives-for-one-run-of-a-client-process
A client SHALL make up its `Hello.client_id` when its process starts and SHALL use it only for the connections of that process; a new process SHALL use a new `client_id`. Reusing a `client_id` in another process, `tilr-driver`'s `client_id` override included, is not supported: a pane MAY drop the new process's numbered input as duplicates without an error.

#### Scenario: A restarted client takes a new id
- **WHEN** a client process exits and is started again
- **THEN** the new process sends a new `client_id` in `Hello`, and its numbered input is numbered from that new identity

#### Scenario: A reused id can lose input
- **WHEN** a new process connects with the `client_id` of an earlier process, with an empty outbox, while a pane has accepted more of that identity's input than it applied
- **THEN** the setup is unsupported: input the new process numbers from the applied counter can be taken for duplicates and dropped silently
