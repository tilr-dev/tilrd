## MODIFIED Requirements

### Requirement: `pane.applied` reports the applied input until the session ends
**ID**: bus-terminal-pane-applied-reports-the-applied-input-until-the-session-ends
`pane.applied {}` SHALL answer within 5 s the caller's applied counters per accessible running pane it sent numbered input to, and `pane.applied {pane_ids}` those of the accessible running panes named. `pane.input_finalize {}` SHALL end the session; an unfinalized one is forgotten an hour after its last connection.

**Verified by**: `input_delivery::finalized_sessions_do_not_accumulate_delivery_history`, `input_delivery::a_stuck_pane_does_not_block_other_panes_hello`, `bus_terminal::failpoints::a_stuck_pane_is_closed_by_pane_applied`, `bus_terminal::failpoints::an_applied_probe_needs_close_authorization_to_kill_a_pane`, `bus_terminal::numbered_input_is_applied_once_across_reconnects`.

#### Scenario: Finalized and expired sessions
- **WHEN** a client finalizes after all its input was answered, and another disconnects without finalizing for an hour
- **THEN** `pane.applied` reports no counters for either afterwards, numbered input on the finalized connection is refused, and bytes still queued for a pty are written

#### Scenario: A stuck pane does not block the others
- **WHEN** a pane process the client sent numbered input to stops reading its input pipe and the client calls `pane.applied`
- **THEN** the answer carries the counters of the other panes and omits the stuck pane
- **AND** timeout recovery closes the stuck pane only if the same credential authorizes `pane.close` for it
