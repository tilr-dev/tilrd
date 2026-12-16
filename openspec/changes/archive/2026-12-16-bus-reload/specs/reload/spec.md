## MODIFIED Requirements

### Requirement: The successor must run and read the state formats
**ID**: reload-the-successor-must-run-and-read-the-state-formats
Before handing over, the supervisor SHALL run `tilrd state-formats` on the executable on disk (10 s limit). It SHALL proceed only on exit 0 with matching `supervisor-state`, `pane-state`, `panes-state` and `bus-state` versions (written version 0 counts as 1) and `reload-check 1`. Otherwise it SHALL log `not reloading: ...` with the reason and keep its code, panes and client connections.

**Verified by**: `reload::a_broken_executable_is_not_reloaded_into`, `reload::an_executable_that_reads_another_state_format_is_not_reloaded_into`, `reload::a_pre_bus_server_refuses_the_bus_build_and_keeps_its_clients_and_panes`, unit test `reload::tests::check_formats_rejects_every_format_mismatch` (crates/tilrd-common/src/reload.rs); itests `UC-067` (`uc_067.py::a_version_with_another_state_format_is_not_reloaded_into_and_the_shells_live_on`).

#### Scenario: Executable that does not run
- **WHEN** the executable is replaced by a script that exits 1 and an explicit reload is requested
- **THEN** the server logs `not reloading`, stays up, and the same client runs a command in its pane

#### Scenario: Another state format
- **WHEN** the new executable prints `supervisor-state 3` and `pane-state 2`
- **THEN** the server logs `reads pane-state format 2, this server writes 3` and does not reload; a later executable printing the matching formats is reloaded into

#### Scenario: An executable without the reload check
- **WHEN** the new executable prints this server's formats but no `reload-check 1`
- **THEN** the server logs `not reloading: ... cannot show that it can resume` and carries on

#### Scenario: Missing bus state support
- **WHEN** a successor reports matching supervisor, pane and pane provider formats but omits `bus-state`
- **THEN** the server logs that the executable does not say which bus-state format it reads and keeps serving its clients

#### Scenario: A pre-bus server cannot reload into the bus build
- **WHEN** a supervisor writing `supervisor-state 2` checks the bus build
- **THEN** it logs `reads supervisor-state format 3, this server writes 2` and the same client can run a command in the same shell
- **AND** switching to the bus build requires a restart that ends open shells

### Requirement: state-formats names what this executable reads
**ID**: reload-state-formats-names-what-this-executable-reads
`tilrd state-formats` SHALL print one `name version` line per format it reads, followed by `reload-check 1`.

**Verified by**: `reload::an_executable_that_reads_another_state_format_is_not_reloaded_into`; itests `UC-067` (`uc_067.py::a_version_with_another_state_format_is_not_reloaded_into_and_the_shells_live_on`).

#### Scenario: Formats of this build
- **WHEN** `tilrd state-formats` runs
- **THEN** it prints `supervisor-state 3\npane-state 3\npanes-state 1\nbus-state 1\nunix-socket 1\nreload-check 1\n`

### Requirement: Client connections end and clients reconnect
**ID**: reload-client-connections-end-and-clients-reconnect
A reload SHALL end every client connection (sockets are not carried over); a client that reconnects SHALL find its panes as they were. Input admitted to the client's delivery queue SHALL reach the pane after reconnection, including input the supervisor had not read before exec. Admitted input SHALL retain its order without loss; replay MAY duplicate input applied but not acknowledged before reload.

**Verified by**: `reload::a_pane_keeps_its_creator_and_profile_across_a_reload`, `input_delivery::unread_input_is_replayed_after_reload_in_the_middle_of_a_batch`; itests `UC-063` (`uc_063.py::a_client_typing_through_an_update_reconnects_and_nothing_typed_is_lost_or_doubled`).

#### Scenario: Typing through an update
- **WHEN** a client types numbered lines into `cat >>typed` through an update
- **THEN** after reconnection every admitted line is in the file in order, allowing replay of input not acknowledged before reload

#### Scenario: An outside participant reconnects after a reload
- **WHEN** a WebSocket participant creates a pane, the server reloads and the participant reconnects with a valid token for the same identity
- **THEN** `pane.list` returns its pane with the same ID and creator

## ADDED Requirements

### Requirement: Bus revocations and renewal deadlines survive reload
**ID**: reload-bus-revocations-and-renewal-deadlines-survive-reload
The supervisor SHALL hand the broker's revocations and renewal deadlines to its successor in `bus-state 1` inside `server-<pid>.state`. The successor SHALL enforce them before accepting external participants.

**Verified by**: `reload::a_reload_keeps_revocations_and_renewal_deadlines`.

#### Scenario: A token was revoked
- **WHEN** the server reloads after revoking a token
- **THEN** the successor denies the token even if the revocation is absent from `bus-revoked`

#### Scenario: A token was renewed
- **WHEN** the server reloads after renewing a token
- **THEN** the successor keeps the original deadline for the superseded token, refuses that token and accepts its valid renewal
