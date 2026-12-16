# reload Specification

## Purpose

Covers how a running `tilrd` picks up a new executable without ending any shell: what triggers a reload, the in-place exec of the supervisor and then of every pane process, the state files handed over in the runtime directory, the checks made before handing over, what carries over (sockets, panes, screens) and what does not (client connections, execs, open streams, `cloudflared`), and what happens when a reload fails halfway. Fetching and installing a release is the `update` spec; Exec, files, SOCKS and the agent have their own specs, only their fate at a reload is here.

## Requirements

### Requirement: SIGUSR1 reloads the server
**ID**: reload-sigusr1-reloads-the-server
Only on an explicit reload request (`SIGUSR1`), including one sent after `tilr update` or installation, the server SHALL exec the executable it was started from in place, and the pane provider SHALL then exec it in place too and have every pane process do the same; every pane SHALL keep its shell (same pid) with its variables and jobs, its title, directory, creation time, `created_by`, `profile` and `sandboxed`.

**Verified by**: `reload::panes_survive_a_reload_asked_for_with_a_signal`, `reload::every_pane_keeps_its_own_shell_across_a_reload`, `reload::the_title_and_directory_of_a_pane_are_kept_across_a_reload`, `reload::a_pane_keeps_its_creator_and_profile_across_a_reload`.

#### Scenario: Reload on a signal
- **WHEN** a pane's shell has set `KEPT=yes` and the server receives `SIGUSR1`
- **THEN** after the client reconnects the pane lists with the same shell pid and `test "$KEPT" = yes` exits 0

#### Scenario: Creator and profile kept
- **WHEN** instance `t-1` created a pane with profile `agent` and the server reloads
- **THEN** `pane.list` lists the pane with `created_by` `instance:t-1` and `profile` `agent`, and `t-1` may still access it

### Requirement: Reloads work with no panes and again and again
**ID**: reload-reloads-work-with-no-panes-and-again-and-again
A reload with no pane open SHALL work and the server SHALL open panes afterwards; a server SHALL be able to reload any number of times in a row.

**Verified by**: `reload::a_reload_with_no_panes_open_works`, `reload::a_server_can_reload_again_and_again`.

#### Scenario: No panes
- **WHEN** a server with no pane gets `SIGUSR1`
- **THEN** it is running, lists no pane, and a new pane runs `true` with exit code 0

### Requirement: Screens, scrollback and programs carry over
**ID**: reload-screens-scrollback-and-programs-carry-over
A pane's screen, terminal modes (alternate screen, mouse, hidden cursor), scrollback and scroll position SHALL be the same after a reload, and its programs SHALL keep answering keys, signals and job control.

**Verified by**: `scroll::history_survives_a_reload`, `scroll::a_scrolled_view_stays_scrolled_through_a_reload`; itests `UC-061` (`uc_061.py::vim_keeps_its_screen_modes_and_buffer_across_a_reload_and_writes_it`, `uc_061.py::htop_keeps_its_modes_across_a_reload_and_answers_keys_and_the_mouse`), `UC-062` (`uc_062.py::ctrl_z_and_fg_after_a_reload_stop_and_resume_a_job`, `uc_062.py::ctrl_c_after_a_reload_interrupts_a_foreground_sleep`, `uc_062.py::a_sleep_running_through_a_reload_is_interrupted_by_ctrl_c`).

#### Scenario: vim across a reload
- **WHEN** vim with an unsaved buffer runs in a pane and the server reloads
- **THEN** the alternate screen, mouse tracking and hidden cursor are as before and `:wq` writes the buffer

#### Scenario: Ctrl+C after a reload
- **WHEN** a `sleep` runs in the foreground through a reload and Ctrl+C is typed
- **THEN** the sleep is interrupted and the shell prompts again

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

### Requirement: A reload keeps pids and command lines and leaves no state file
**ID**: reload-a-reload-keeps-pids-and-command-lines-and-leaves-no-state-file
The supervisor and each pane process SHALL be exec'd with the arguments they were started with, keeping their pid and their `ps` command line, and the server SHALL log `resumed after reload with N pane(s)`. Each state file SHALL be removed as its successor reads it, so no `*.state` file is left.

**Verified by**: `reload::a_reload_shows_in_no_command_line_and_leaves_no_file_behind`; itests `UC-060` (`uc_060.py::update_from_the_cdn_keeps_every_program_in_the_panes_alive`).

#### Scenario: Same processes
- **WHEN** a server with one pane reloads
- **THEN** the pane's pid and the command lines of the supervisor and the pane process (`pane --id <id> ...`) are unchanged and no `.state` file is left in the runtime directory or `panes/`

### Requirement: State files are private and written whole or not at all
**ID**: reload-state-files-are-private-and-written-whole-or-not-at-all
The supervisor SHALL leave its state in `<runtime dir>/server-<pid>.state` and a pane process in `<runtime dir>/panes/<pane id>.state`, mode 0600 in a private directory, each written to `.<name>.tmp` next to it, synced and renamed. A failed write (a full disk) SHALL remove the temporary file, and that process SHALL not reload and carry on as it was.

**Verified by**: itests `UC-065` (`uc_065.py::a_reload_with_no_room_for_its_state_keeps_the_server_and_its_panes`).

#### Scenario: No room for the supervisor's state
- **WHEN** the runtime directory's disk is full and the server receives `SIGUSR1`
- **THEN** the log has no `resumed after reload with`, the client stays connected, every pane and shell is as it was, and no state or temporary file is left

### Requirement: A pane that cannot save its state stays as it is
**ID**: reload-a-pane-that-cannot-save-its-state-stays-as-it-is
When the supervisor's state fits but a pane's does not, that pane process SHALL carry on in the code it has, and every pane SHALL live on with its shell; no half-written state file SHALL be left.

**Verified by**: itests `UC-065` (`uc_065.py::a_reload_with_room_for_the_servers_state_but_not_the_panes_keeps_every_pane`).

#### Scenario: One page free
- **WHEN** only 4 KiB is free on the runtime disk and the server reloads
- **THEN** every pane and its programs are as before and `state_files` is empty; with room again the next reload goes through

### Requirement: Stale state files are swept at start
**ID**: reload-stale-state-files-are-swept-at-start
A supervisor that starts or has just reloaded SHALL remove `server-*.state` in the runtime directory and `*.state` in `panes/`, and their `.*.state.tmp` temporaries, that are older than one hour.

**Verified by**: `reload::stale_state_files_are_swept_at_start`.

#### Scenario: Leftover from a crashed reload
- **WHEN** a `server-1234.state` file two hours old is in the runtime directory and the server starts
- **THEN** the file is removed

### Requirement: The TCP listener carries over
**ID**: reload-the-tcp-listener-carries-over
A reload SHALL keep the TCP listening socket open across the exec, so the port is never closed and clients reconnect to the same address.

**Verified by**: `reload::panes_survive_a_reload_asked_for_with_a_signal`; itests `UC-003` (`uc_003.py::installing_a_new_release_reloads_the_running_server_and_keeps_its_shells`).

#### Scenario: Client on TCP 7890
- **WHEN** a client connected over `ws://127.0.0.1:7890` sees the server reload
- **THEN** it reconnects to the same port and finds its pane

### Requirement: The unix socket and its lock carry over
**ID**: reload-the-unix-socket-and-its-lock-carry-over
If the successor prints `unix-socket 1`, the unix socket's listener and its flock lock (`tilrd.sock.lock`) SHALL be handed over, so the socket stays at its path and locked throughout.

**Verified by**: `local::a_reload_keeps_the_socket_and_its_lock`.

#### Scenario: Reload with local clients
- **WHEN** a server listening on its unix socket reloads
- **THEN** `tilrd.sock` stays at its path, its lock stays held, and local clients reconnect to it

### Requirement: A successor that cannot take the socket
**ID**: reload-a-successor-that-cannot-take-the-socket
If the successor does not print `unix-socket 1`, a server that serves its unix socket SHALL NOT reload into it (`not reloading: <exe> cannot take over the Unix socket this server serves`), whether or not it also has a TCP port; the socket and its lock stay served. A server without a unix socket (`--no-socket`) reloads as before.

**Verified by**: `local::a_server_on_its_socket_alone_does_not_reload_into_one_that_cannot_take_it`, `local::a_server_with_a_port_does_not_reload_into_one_that_cannot_take_its_socket`.

#### Scenario: Socket alone, older successor
- **WHEN** a server started with `--no-listen` has its executable replaced by one whose `state-formats` lacks `unix-socket 1` and an explicit reload is requested
- **THEN** the log says `cannot take over the Unix socket this server serves`, the server keeps running and `tilrd ps` works

#### Scenario: Socket and port, older successor
- **WHEN** a server with a TCP port and its unix socket has its executable replaced by one whose `state-formats` lacks `unix-socket 1` and an explicit reload is requested
- **THEN** it does not reload, and `tilrd ps` works through the socket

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

### Requirement: Pane input and output are not lost across a reload
**ID**: reload-pane-input-and-output-are-not-lost-across-a-reload
Output a pane prints during a reload SHALL reach the client after it reconnects. Queued PTY input bytes and latency marks SHALL survive exec. Delivery counters and pending delivery acknowledgement boundaries SHALL NOT survive exec: each pane starts with an empty delivery map. A client replaying input applied but not acknowledged before reload MAY duplicate that input, including an already written prefix of a partially written frame. This is an accepted risk of a manually requested reload.

**Verified by**: `reload::output_printed_during_a_reload_is_not_lost`, `reload::input_typed_just_before_a_reload_reaches_the_shell`, `metrics::the_last_input_and_input_still_waiting_survive_a_reload`, `input_delivery::exec_resets_delivery_history_and_preserves_pending_bytes`.

#### Scenario: Input just before
- **WHEN** a client types a command and the server reloads at once
- **THEN** queued bytes reach the shell; replay may duplicate bytes that were not acknowledged before reload

#### Scenario: Reload during a batch
- **WHEN** a pane reloads with part of an input frame still waiting for the PTY and the client replays it
- **THEN** the restored pending suffix is preserved, Hello reports no applied counter, and replay may duplicate the already written prefix or queued suffix

### Requirement: A stuck pane process is closed, not carried over
**ID**: reload-a-stuck-pane-process-is-closed-not-carried-over
A pane process that does not take the input already queued for it within 5 seconds SHALL be killed (log `pane process is stuck, closing it`) and its pane closed; the others SHALL be carried over. A reload asked for while a pane is starting SHALL be retried every 200 ms.

**Verified by**: itests `UC-068` (`uc_068.py::panes_created_while_the_server_reloads_are_whole_or_absent_and_every_reload_happens`).

#### Scenario: Panes created during reloads
- **WHEN** panes are created while the server reloads repeatedly
- **THEN** each pane is whole or absent and every reload happens

### Requirement: A pane that cannot hand over carries on
**ID**: reload-a-pane-that-cannot-hand-over-carries-on
Before its own exec a pane process SHALL check its successor the same way, with a copy of its state (`panes/<pane id>.check.state`). A pane process whose reload fails before its exec, its check included, SHALL log `reload failed` (for a failed check with `the new executable could not resume` and the reason), remove its state files and carry on in the code it has with its shell; a pane process that crashes in its live resume SHALL be lost (its shell ends) and the other panes SHALL carry on.

**Verified by**: `reload::a_pane_that_cannot_hand_over_carries_on_in_the_code_it_has`, `reload::a_pane_whose_successor_fails_the_check_carries_on`, `reload::a_pane_that_crashes_taking_over_is_lost_and_the_others_carry_on`, `reload::a_shell_that_exits_after_a_reload_still_reports_its_exit_code`.

#### Scenario: Pane resume panics in the check
- **WHEN** the failpoint `pane-resume=panic` is set and the server reloads
- **THEN** the supervisor runs the new code, the pane process logs `reload failed` and `the new executable could not resume`, and the pane is still listed with the same shell, its variables and its screen

#### Scenario: One pane crashes taking over
- **WHEN** two panes are open and the first pane's process panics in its live resume after a reload (`pane-resume-live:<pane id>=panic`)
- **THEN** the server logs `pane process died`, lists only the second pane with its same shell and variables, and the first pane's shell exits

### Requirement: A reload that fails before the handover changes nothing
**ID**: reload-a-reload-that-fails-before-the-handover-changes-nothing
If anything fails before the supervisor's exec (its state, its descriptors, the exec), it SHALL log `reload failed: ...`, remove its state file and carry on as before: same client connections, panes and shells, and new panes open.

**Verified by**: `reload::a_reload_that_fails_before_the_handover_leaves_everything_as_it_was`.

#### Scenario: Failure just before exec
- **WHEN** the failpoint `reload-before-exec=error` is set and the server gets `SIGUSR1`
- **THEN** it logs `reload failed`, the same connection runs `test "$KEPT" = yes` with the same shell pid, and a new pane opens

### Requirement: No shell outlives a server lost in a reload
**ID**: reload-no-shell-outlives-a-server-lost-in-a-reload
A successor that passed the reload check and then fails or crashes taking over SHALL end the server, as SHALL a supervisor killed mid-reload; every shell SHALL then exit, so none is left where no client can reach it. `SIGTERM` before or after a reload SHALL end the shells.

**Verified by**: `reload::a_version_that_crashes_taking_over_ends_the_server_and_its_shells`, `reload::a_server_killed_in_the_middle_of_a_reload_leaves_no_shell_behind`, `reload::stopping_the_server_after_a_reload_ends_the_shells`.

#### Scenario: Successor panics on resume
- **WHEN** the failpoint `supervisor-resume-live=panic` is set and the server reloads
- **THEN** the server process ends and the pane's shell exits

### Requirement: Inherited processes are waited without leaks
**ID**: reload-inherited-processes-are-waited-without-leaks
Pane processes inherited through a reload SHALL be waited for as children (by a pidfd on Linux 5.3+), so that after any number of reloads the supervisor holds as many descriptors as before the first one and no orphan or zombie is left.

**Verified by**: itests `UC-069` (`uc_069.py::fifty_reloads_under_load_leave_no_orphans_and_no_descriptor_leaks`), `UC-060` (`uc_060.py::update_from_the_cdn_keeps_every_program_in_the_panes_alive`).

#### Scenario: Fifty reloads under load
- **WHEN** the server reloads 50 times in a row with busy panes
- **THEN** the supervisor's descriptor count equals the count before the first reload and no orphan process is left

### Requirement: cloudflared is stopped before the exec
**ID**: reload-cloudflared-is-stopped-before-the-exec
Before its exec the supervisor SHALL stop its `cloudflared` (killed if it does not exit in time) so it never runs alongside the successor's; the successor SHALL start its own, and a reload that fails SHALL give the old supervisor its `cloudflared` back.

**Verified by**: `cloud::a_reload_replaces_cloudflared_with_one_of_the_new_server`, `cloud::a_cloudflared_ignoring_sigterm_does_not_hold_back_a_reload`.

#### Scenario: Linked server reloads
- **WHEN** a server with its tunnel up gets `SIGUSR1`
- **THEN** the new supervisor connects to Cloud again with a different `cloudflared` pid and the old `cloudflared` is gone

#### Scenario: cloudflared ignores SIGTERM
- **WHEN** a reload starts while the tunnel's `cloudflared` ignores SIGTERM
- **THEN** the old `cloudflared` is killed about 3 s later, the reload completes, and only the successor's `cloudflared` runs

### Requirement: Execs end at a reload
**ID**: reload-execs-end-at-a-reload
Execs SHALL NOT be handed over: each running exec and its process group SHALL be killed and its client SHALL get `ExecExit` with `reason` `reload` and `signal` 9 before the connection goes; see the `exec` spec.

**Verified by**: `exec::a_reload_ends_the_programs_and_their_clients_hear_why`.

#### Scenario: Exec at a reload
- **WHEN** a client runs `sh -c 'sleep 60 & ...; wait'` as an exec and the server gets `SIGUSR1`
- **THEN** the client gets `ExecExit` with `reason` `reload` and `signal` 9, the program and its child are gone, and an exec after reconnecting works

### Requirement: SOCKS sessions and agent streams end at a reload
**ID**: reload-socks-sessions-and-agent-streams-end-at-a-reload
A SOCKS session or an SSH agent stream open at a reload SHALL end for both sides (the service and the program read EOF), new ones SHALL work afterwards, and the panes' agent socket SHALL be made again at the same path.

**Verified by**: `agent::the_panes_socket_works_after_a_reload`; itests `UC-064` (`uc_064.py::a_socks_session_open_during_an_update_ends_for_the_service_and_a_new_one_works`, `uc_064.py::an_agent_stream_open_during_an_update_ends_for_the_program_and_the_next_one_works`).

#### Scenario: SOCKS session through an update
- **WHEN** a SOCKS session to an echo service is open and the executable is replaced and an explicit reload is requested
- **THEN** the service sees its connection end, the client's side ends too, and a new session echoes 1 MB

### Requirement: A file write cut by a reload leaves the file as it was
**ID**: reload-a-file-write-cut-by-a-reload-leaves-the-file-as-it-was
An `FsWrite` cut by a reload SHALL fail, leave the target file as it was and leave no temporary file; the same write retried SHALL succeed (see the `files` spec).

**Verified by**: itests `UC-064` (`uc_064.py::a_file_write_broken_by_an_update_leaves_the_file_as_it_was_and_the_retry_works`).

#### Scenario: File write cut by an update
- **WHEN** an 8 MiB chunked `FsWrite` is in progress and the executable is replaced and an explicit reload is requested
- **THEN** the target keeps its old content, no `.tilr-write-*` file is left, and the retried write succeeds

### Requirement: Temporary files of cut writes are swept at start
**ID**: reload-temporary-files-of-cut-writes-are-swept-at-start
Each file write SHALL note its temporary file in `<runtime dir>/writes/` (`<pid>-<random>`). A server that starts or has just reloaded SHALL, before any write, remove the temporary files (absolute paths, names containing `.tilr-write-`) noted by a process that is gone or by itself, and the notes.

**Verified by**: itests `UC-064` (`uc_064.py::a_file_write_broken_by_an_update_leaves_the_file_as_it_was_and_the_retry_works`).

#### Scenario: Write cut by an exec
- **WHEN** a reload execs the supervisor while a write's temporary file exists and its note names the supervisor's pid
- **THEN** the successor removes the temporary file and the note at start

### Requirement: Rollback and roll-forward keep the panes
**ID**: reload-rollback-and-roll-forward-keep-the-panes
Reloading into an older executable and forward again SHALL keep the panes and their programs, as long as each executable reads the state the running one writes.

**Verified by**: itests `UC-066` (`uc_066.py::rolling_back_and_forward_again_keeps_the_panes_and_their_programs`).

#### Scenario: Back and forth
- **WHEN** the server updates to the next release, back to the current one and forward again
- **THEN** after each step it reports the expected version, keeps its pid and every program in its panes

### Requirement: The successor shows it can resume before the exec
**ID**: reload-the-successor-shows-it-can-resume-before-the-exec
Before its exec, and before it stops anything for the reload, the supervisor SHALL run the executable on disk with the server's command line and environment and `TILR_RELOAD_CHECK` naming a copy of the state it would hand over (`server-<pid>.check.state`, 0600, in the runtime directory). It SHALL exec only after that process answers `ok` on its stdout and exits 0 within 10 s, and SHALL serve its clients and panes while it waits.

**Verified by**: `reload::a_successor_that_panics_resuming_is_not_reloaded_into`, `reload::a_successor_is_checked_while_the_server_serves_and_then_reloaded_into`; itests `UC-06A` (`uc_06a.py::a_version_that_crashes_resuming_is_not_reloaded_into_and_the_shells_live_on`).

#### Scenario: Successor panics on resume
- **WHEN** the failpoint `supervisor-resume=panic` is set and the server gets `SIGUSR1`
- **THEN** the log has `not reloading: the new executable could not resume` and `failpoint supervisor-resume`, the server keeps its pid, the same client runs a command in its pane with the same shell pid, and no `*.state` file is left

#### Scenario: A slow check that passes
- **WHEN** the check takes 1.5 s (`supervisor-resume=sleep:1500`) and then answers `ok`
- **THEN** the same client runs a command during the check, and afterwards the server execs in place with the same pid and keeps its pane and shell

#### Scenario: A release that crashes resuming
- **WHEN** `tilrd update` installs a release whose `tilrd` reads this server's state but crashes as it resumes
- **THEN** the server does not exec it, keeps its pid, listener, connections and every program in its panes, and still reports the old version

### Requirement: A successor that fails its check is not reloaded into
**ID**: reload-a-successor-that-fails-its-check-is-not-reloaded-into
When the check process answers `error: <reason>`, ends in any other way or does not answer within 10 s, the supervisor SHALL kill it if it still runs, remove the check file, log `not reloading: the new executable could not resume: <reason>` (its answer, or how it ended and the last lines of its stderr) and carry on unchanged: same pid, connections, execs, panes and shells.

**Verified by**: `reload::a_successor_that_rejects_the_command_line_is_not_reloaded_into`, `reload::a_successor_that_refuses_the_configuration_is_not_reloaded_into`, `reload::a_successor_that_never_answers_the_check_is_not_reloaded_into`.

#### Scenario: Successor rejects the command line
- **WHEN** a server started with `--socket` gets `SIGUSR1` after its executable was replaced by one that prints this server's formats in `state-formats` but exits 2 with `error: unexpected argument '--socket' found` when given `--socket`
- **THEN** no exec happens, the server keeps its pid, connection and panes, its socket stays, and the log names `--socket`

#### Scenario: Configuration the successor refuses
- **WHEN** a key the executable does not know is added to the configuration file and the server gets `SIGUSR1`
- **THEN** no exec happens, the log has `unknown field`, and the server keeps running with its panes; with the key removed the next reload goes through

#### Scenario: Successor that never answers
- **WHEN** the check process neither answers nor exits within 10 s (`supervisor-resume=sleep:20000`)
- **THEN** the same client runs commands while it waits, the process is killed after 10 s, the log says `did not answer within 10 s`, the reload is refused, and no `*.check.state` file is left

### Requirement: The check process resumes without taking over
**ID**: reload-the-check-process-resumes-without-taking-over
A `tilrd` started with `TILR_RELOAD_CHECK` SHALL parse its command line, load the configuration file, read the state file the variable names and resume up to taking over the descriptors it names (a pane process restores its screen), then write one line, `ok` or `error: <reason>` (a panic included), to stdout and exit 0 or 1. It MUST NOT bind, lock, accept, start panes or `cloudflared`, or touch those descriptors.

**Verified by**: `reload::a_successor_that_refuses_the_configuration_is_not_reloaded_into`, `reload::a_pane_whose_successor_fails_the_check_carries_on`.

#### Scenario: Check of a pane process
- **WHEN** a pane process's successor is run with `TILR_RELOAD_CHECK` and its resume panics (`pane-resume=panic`)
- **THEN** it answers `error: panicked ...`, and the pane process it checked for keeps its pty and shell

### Requirement: Signals are held across the exec
**ID**: reload-signals-are-held-across-the-exec
SIGUSR1, SIGHUP, SIGTERM and SIGINT arriving between the moment the supervisor commits to its exec and its successor's handlers SHALL NOT kill the supervisor and SHALL NOT be taken by any thread of the image being replaced: they SHALL be held across the exec and handled by the successor as the server handles them (SIGUSR1 one reload, SIGHUP ignored, SIGTERM and SIGINT a clean shutdown). Panes, shells and programs the supervisor or its successor starts SHALL NOT inherit them blocked.

**Verified by**: `reload::a_sigterm_while_the_supervisor_execs_waits_for_the_successor`, `reload::signals_arriving_while_the_successor_starts_are_held_for_it`, `reload::a_sigterm_while_the_successor_starts_stops_the_server_cleanly`, `reload::a_sigint_while_the_successor_starts_stops_the_server_cleanly`, `reload::a_storm_of_reload_signals_costs_no_shell`.

#### Scenario: SIGTERM while the supervisor execs
- **WHEN** the supervisor receives SIGTERM right before its exec (`reload-exec=sleep:1500`)
- **THEN** no thread of the old image takes it: the successor logs `SIGTERM came during the reload`, shuts down cleanly (exit status 0, `shutting down` in the log) and the shells end

#### Scenario: SIGHUP and SIGUSR1 right after the exec
- **WHEN** the supervisor receives SIGHUP and SIGUSR1 while its successor is starting (`supervisor-resume-live=sleep:1500`)
- **THEN** the server and its panes keep running, the log has `SIGHUP ignored`, the server reloads once more, and a shell started afterwards dies of `kill -HUP $$`

#### Scenario: SIGTERM right after the exec
- **WHEN** the supervisor receives SIGTERM while its successor is starting
- **THEN** the successor shuts down cleanly (exit status 0, `shutting down` in the log) and the shells end

#### Scenario: SIGINT right after the exec
- **WHEN** the supervisor receives SIGINT while its successor is starting (`supervisor-resume-live=sleep:1500`)
- **THEN** the successor shuts down cleanly (exit status 0, `shutting down` in the log), the shells end and the socket and lock file are removed

#### Scenario: A storm of SIGUSR1
- **WHEN** SIGUSR1 is sent every 20 ms for 3 seconds
- **THEN** the server reloads several times, keeps its pid and its pane's shell

### Requirement: A refused reload keeps the socket serving
**ID**: reload-a-refused-reload-keeps-the-socket-serving
When a reload is refused or fails before the handover, the Unix socket file and its lock SHALL stay in place and keep serving, so that `tilr` MUST NOT start a second server.

**Verified by**: `local::a_refused_reload_keeps_the_socket_and_its_lock`; itests `UC-06B` (`uc_06b.py::a_refused_reload_keeps_the_socket_and_tilr_finds_the_same_server`).

#### Scenario: Successor fails its check
- **WHEN** a reload is refused because the successor fails the reload check
- **THEN** the socket file and its lock are in place, a local client connects through the socket, and no second `tilrd` runs

#### Scenario: A server started by tilr
- **WHEN** a server `tilr` started (with `--socket` and `--lock-fd`) has its executable replaced by a release that crashes resuming and an explicit reload is requested
- **THEN** the reload is refused, `tilr ls` lists the same panes, and a new `tilr` attaches to the same server with the same shell

### Requirement: Soft wraps carry over
**ID**: reload-soft-wraps-carry-over
A line soft-wrapped across the boundary between the history and the screen, and a pending wrap at the last column, SHALL be the same after a pane reload as before it.

**Verified by**: unit tests `ghostty::tests::snapshot_keeps_a_line_wrapped_across_the_history_border`, `ghostty::tests::snapshot_keeps_a_pending_wrap`; `scroll::a_line_wrapped_across_the_history_border_stays_one_line_after_a_reload`.

#### Scenario: Wrapped line at the border
- **WHEN** a long line wraps across the top of the screen into the history and the server reloads
- **THEN** copying the line from the history gives one line, as before the reload

#### Scenario: Pending wrap
- **WHEN** a program prints exactly as many characters as the pane has columns, the server reloads, and the program prints `x`
- **THEN** `x` is at the start of the next row and the last cell of the first row is unchanged

### Requirement: A closing pane is still killed after a reload
**ID**: reload-a-closing-pane-is-still-killed-after-a-reload
A pane whose program was sent `ClosePane` and has not exited SHALL still be killed at its deadline after a reload: the pane state SHALL carry the time left and the process groups being ended.

**Verified by**: `reload::a_closing_pane_is_still_killed_after_a_reload`.

#### Scenario: Reload during close
- **WHEN** a pane runs `sh -c 'trap "" HUP; sleep 1000'`, a client sends `ClosePane`, and the server reloads within 2 s
- **THEN** the `sleep` is killed when the deadline passes and the reconnected client gets `PaneExited` for the pane

### Requirement: Images in the history carry over
**ID**: reload-images-in-the-history-carry-over
A kitty graphics placement whose top row is in the history SHALL be in the same place in the history after a pane reload.

**Verified by**: unit test `ghostty::tests::snapshot_keeps_an_image_scrolled_into_the_history`.

#### Scenario: Image scrolled partly off the screen
- **WHEN** an image is placed and output scrolls its top row into the history, and the server reloads
- **THEN** the first frame after the reload has the placement with the same negative top row, and scrolling back one row shows it whole

### Requirement: The cursor is where it was under origin mode
**ID**: reload-the-cursor-is-where-it-was-under-origin-mode
The cursor of a pane with a scrolling region, or left and right margins (`?69`), and origin mode on SHALL be on the same cell after a pane reload as before it, a pending wrap included; the left and right margins SHALL be the same too.

**Verified by**: unit test `ghostty::tests::snapshot_keeps_the_cursor_under_origin_mode`; `reload::the_cursor_under_origin_mode_is_where_it_was_after_a_reload`.

#### Scenario: Region and origin mode
- **WHEN** a program sets the scrolling region to rows 3 to 8, turns on origin mode, moves the cursor to the second row of the region, and the server reloads
- **THEN** the cursor is on the second row of the region, and the next character printed lands there

#### Scenario: Left and right margins
- **WHEN** a program turns on `?69`, sets the left and right margins to columns 5 to 15 and the scrolling region, turns on origin mode, and the server reloads
- **THEN** the cursor is on the same cell, and text printed from there wraps at column 15 to column 5 of the next row

### Requirement: A failed exec leaves SIGPIPE ignored
**ID**: reload-a-failed-exec-leaves-sigpipe-ignored
When the exec of a reload fails, in the supervisor or in a pane process, the process SHALL carry on with SIGPIPE ignored as before the reload, so a later write to a pipe or socket whose reader is gone MUST fail with an error and MUST NOT kill it.

**Verified by**: `reload::a_broken_pipe_after_a_failed_exec_does_not_kill_the_server`.

#### Scenario: A broken pipe after a failed exec
- **WHEN** a reload's exec fails in `execvp` (`reload-exec-missing=error`) and the server then logs to a stderr pipe whose reader has closed
- **THEN** the server keeps running, the same connection works and its pane keeps its shell

### Requirement: A stop asked for while a reload prepares its exec is not lost
**ID**: reload-a-stop-asked-for-while-a-reload-prepares-its-exec-is-not-lost
A SIGTERM or SIGINT arriving after the supervisor has read its events a last time and before its exec SHALL stop the server: the successor SHALL shut down cleanly (exit status 0, `shutting down` in the log), or, if the exec fails, the server itself.

**Verified by**: `reload::a_sigterm_while_the_reload_prepares_its_exec_stops_the_server`.

#### Scenario: SIGTERM while the panes detach
- **WHEN** the supervisor receives SIGTERM after its last read of events and before the exec (`reload-after-drain=sleep:1500`, once the log has `failpoint reload-after-drain: sleeping`)
- **THEN** the exec goes ahead, the successor logs `SIGTERM came during the reload`, exits with status 0, and the shells end

### Requirement: A child that failed to start does not hold up a reload
**ID**: reload-a-child-that-failed-to-start-does-not-hold-up-a-reload
A reload SHALL NOT wait for a child whose start ended in a panic: the next reload SHALL go through. If the server's threads cannot be made to hold the reload signals within 5 seconds, the reload SHALL fail with `reload failed: ... the signals cannot be held` in the log and the server SHALL carry on as before.

**Verified by**: `cloud::a_panic_starting_cloudflared_does_not_hold_up_the_next_reload`.

#### Scenario: A panic starting cloudflared
- **WHEN** starting `cloudflared` panics (`spawn-unblocked=panic`) and the server is then sent SIGUSR1
- **THEN** the log has `resumed after reload` and no `reload failed`, and the successor starts `cloudflared` again

### Requirement: Tests explicitly release paused failpoints
**ID**: reload-tests-explicitly-release-paused-failpoints
With `failpoints`, each `name=pause` hit configured by `TILR_FAILPOINTS` or `TILR_FAILPOINTS_FILE` SHALL open a new Unix stream connection to `TILR_FAILPOINTS_SOCKET`, send its name and a newline, and wait for byte `r`. Time SHALL NOT release a point. Missing socket configuration, I/O failure, EOF or another byte SHALL fail the point. Without `failpoints`, these variables SHALL have no effect.

**Verified by**: `reload::a_successor_is_checked_while_the_server_serves_and_then_reloaded_into`, `reload::a_runtime_named_pause_holds_a_pane_check_until_released`, `reload::a_disconnected_pause_controller_refuses_the_reload`.

#### Scenario: Pause a successor check
- **WHEN** the test receives `supervisor-resume` on its control socket
- **THEN** the original server still serves its client while the check waits; sending `r` allows the reload and the same shell survives

#### Scenario: Runtime pane name and repeated hits
- **WHEN** the test writes `pane-resume:<pane id>=pause` to the failpoints file after creating the pane and triggers a reload
- **THEN** the named check waits for its own release and the pane resumes successfully; a later reload waits on a fresh connection with no stale release and resumes the pane again after release

#### Scenario: Controller disappears
- **WHEN** the test closes a paused successor's connection without sending `r`
- **THEN** the check fails and the original server keeps serving

#### Scenario: The async runtime keeps serving
- **WHEN** an async caller needs the runtime to keep serving while a failpoint is paused
- **THEN** it SHALL run the blocking point on a blocking thread and await it

### Requirement: Replacing the executable does not request reload
**ID**: reload-replacing-the-executable-does-not-request-reload
Replacing the installed executable SHALL NOT trigger a reload. Only an explicit request SHALL initiate the successor checks and reload. The obsolete `--no-auto-reload` option SHALL be rejected as an unknown argument.

**Verified by**: `reload::replacement_waits_for_an_explicit_request_and_keeps_the_shells`, `reload::the_obsolete_auto_reload_option_is_rejected`.

#### Scenario: Replace without a request
- **WHEN** the installed executable is atomically replaced while a client is connected
- **THEN** the same connection keeps serving and the server has not initiated a reload

#### Scenario: Explicit request after replacement
- **WHEN** the executable is replaced and the server receives `SIGUSR1`
- **THEN** the server checks its successor and reloads with the same shells

#### Scenario: Removed option
- **WHEN** `tilrd --no-auto-reload` runs
- **THEN** argument parsing rejects the unknown option

### Requirement: Installation requests reload explicitly
**ID**: reload-installation-requests-reload-explicitly
`tilrd reload` SHALL send `SIGUSR1` only to this user's supervisors running from that installation path, excluding pane and command processes and other installations. It SHALL exit successfully without starting a server when none is running. Update and installation SHALL use this explicit request after the atomic rename.

**Verified by**: `reload::an_explicit_request_selects_only_its_installation_without_a_socket`, `reload::an_explicit_request_with_no_server_starts_nothing`, `client::deploy_reloads_a_server_on_a_custom_socket`; itests `UC-003` (`uc_003.py::installing_a_new_release_reloads_the_running_server_and_keeps_its_shells`), `UC-07C` (`uc_07c.py::deploy_installs_and_starts_tilrd_on_a_host_reached_over_ssh`).

#### Scenario: Select the installed server
- **WHEN** servers from two installation paths are running and `tilrd reload` runs from one installation
- **THEN** only that installation's supervisor receives a reload request and keeps its panes

#### Scenario: No running server
- **WHEN** `tilrd reload` runs with no supervisor from its installation
- **THEN** it exits 0 and starts no server

#### Scenario: Deploy over SSH
- **WHEN** `tilr deploy` replaces an existing server installation over SSH
- **THEN** it explicitly requests reload after replacing the binaries, including servers on custom sockets, and the running server keeps its shells and their state

### Requirement: Reload checks and executes the installation path
**ID**: reload-reload-checks-and-executes-the-installation-path
The supervisor SHALL check the executable at its installation path and exec that same path. Replacement between check and exec is an accepted risk, without locks, pinned descriptors or private copies.

**Verified by**: `reload::a_second_atomic_replacement_before_exec_keeps_the_shells`.

#### Scenario: Replacement between check and exec
- **WHEN** another atomic replacement occurs after the successor checks and before exec
- **THEN** the server executes the file now at the installation path, which may differ from the checked file
- **AND** a successor that fails after exec follows the existing reload failure behavior

### Requirement: Reload storm verification waits for queued work
**ID**: reload-reload-storm-verification-waits-for-queued-work

A dedicated regression SHALL distinguish successor initialization from the reload queued by SIGUSR1 during restoration. The periodic storm test SHALL end with an exec-fenced signal, acknowledged by its successor as held across exec. Both tests SHALL wait for the queued reload's successor to resume before verifying the original shell, using event-controlled pauses for ordering.

**Verified by**: `reload::signals_during_restoration_wait_for_the_queued_reload`, `reload::a_storm_of_reload_signals_costs_no_shell`.

#### Scenario: Signals queue a reload before pane restoration completes
- **WHEN** a burst of SIGUSR1 arrives after the successor installs its handlers but before it announces resume
- **THEN** the test does not treat that resume as completion of the queued reload
- **AND** it connects its verification client only after the queued reload's successor resumes, and observes the original shell and server pid

#### Scenario: Periodic storm completion fences its final signal across exec
- **WHEN** periodic SIGUSR1 traffic has ended and the supervisor reaches an event-controlled pause immediately before exec with signals held on all its threads
- **AND** the test sends a final SIGUSR1 and releases the pause
- **THEN** the successor records that held signal before its initialization resume
- **AND** the test waits for the additional reload queued by that signal before verifying the original shell
- **AND** buffered receipts from earlier storm signals cannot satisfy the fence

### Requirement: The pane provider follows the server's reload
**ID**: reload-the-pane-provider-follows-the-server-s-reload
Told `reloading` by the server, the pane provider SHALL check the executable on disk as the server does (`state-formats` and the successor check) and, when the check passes, exec it in place with its bus connection, the pipes to the pane processes and `panes-<pid>.state` (`panes-state 1`), then say `Hello` again and ask every pane process to reload; when the check fails it SHALL say `Hello` again with its old code and log why, its panes kept.

**Verified by**: `reload::the_pane_provider_reloads_after_the_server`, `reload::failpoints::a_pane_provider_whose_successor_fails_its_check_keeps_its_panes`.

#### Scenario: New code in the pane provider
- **WHEN** the executable on disk is replaced and the server reloads
- **THEN** the pane provider keeps its pid, runs the new executable, and its panes keep their shells

#### Scenario: A successor that fails its check
- **WHEN** the pane provider's successor check fails during a reload of the server
- **THEN** the pane provider says `Hello` again, the log says why, and its panes keep their shells

### Requirement: Only a pane provider exec'd by its predecessor takes its state
**ID**: reload-only-a-pane-provider-exec-d-by-its-predecessor-takes-its-state
A reloading pane provider SHALL exec its successor with `TILR_PANES_RESUME` set to its pid, and a provider SHALL take `panes-<pid>.state` only when that variable names its own pid; one started afresh SHALL remove a file there (left by a provider with the same pid that died before its exec) without taking its descriptors. No pane SHALL get the variable.

**Verified by**: `provider::reload::tests::a_provider_started_afresh_removes_a_stale_state_file_of_its_pid` and `provider::reload::tests::a_provider_execd_by_its_predecessor_takes_its_state` (`crates/tilr-panes/src/provider/reload.rs`).

#### Scenario: A stale state file
- **WHEN** a pane provider starts afresh and `panes-<its pid>.state` exists
- **THEN** it removes the file and starts with no panes

### Requirement: Stuck panes hold up the pane provider's reload for a bounded time
**ID**: reload-stuck-panes-hold-up-the-pane-provider-s-reload-for-a-bounded-time
Before its exec the pane provider SHALL wait for its pane processes to take their queued input within one 5 s deadline for all of them, and SHALL reap the stuck ones it kills within one more 5 s, so that however many are stuck its successor says `Hello` within the server's limit.

**Verified by**: `provider::reload::tests::stuck_panes_are_waited_for_within_one_deadline_together` (`crates/tilr-panes/src/provider/reload.rs`).

#### Scenario: Three stuck panes
- **WHEN** three pane processes do not take their input during the provider's reload
- **THEN** the wait for them ends 5 s after it began, not 15 s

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

## Notes

- Write-whole state files and the write sweep have no cargo integration test; they are covered by itests UC-064 / UC-065 and by unit tests in `crates/tilrd-common/src/reload.rs` (`a_state_file_is_replaced_whole_and_nothing_else_is_left`, `a_state_file_that_cannot_be_written_leaves_nothing_behind`).
- Also covered: `reload::stopping_the_server_ends_the_shells` (SIGTERM without a reload); `uc_061.py::htop_keeps_its_modes_across_a_reload_and_answers_keys_and_the_mouse`, `uc_062.py::ctrl_c_after_a_reload_interrupts_a_foreground_sleep`, `uc_062.py::a_sleep_running_through_a_reload_is_interrupted_by_ctrl_c`.
- UC-064 and UC-065 were red until 2026-10-17 per itests/USE_CASES.md:136-137 and are green at HEAD; no known red reload case.
- Failpoints (`TILR_FAILPOINTS`, `TILR_FAILPOINTS_FILE`; actions `error`, `panic`, `exit`, `kill`, `sleep:MS`, `pause`) used here: `reload-before-exec`, `supervisor-resume` and `pane-resume`, `pane-resume:<pane id>` (in the check run of a successor), `supervisor-resume-live` and `pane-resume-live`, `pane-resume-live:<pane id>` (in the live resume after the exec), `pane-reload-before-exec`, `pane-reload-after-snapshot` (after the pane's state snapshot, before the successor check; used by `metrics::the_last_input_and_input_still_waiting_survive_a_reload`), `reload-after-drain`, `reload-exec`, `reload-exec-missing`, `spawn-unblocked`. A `sleep:MS` action logs `failpoint NAME: sleeping MS ms` first, for a test to act while the process sleeps. Only with the `failpoints` feature; a release has none.
- The check run is not checked from outside for binding or locking nothing ("The check process resumes without taking over"): the tests see that the server keeps its socket, connections and panes through it.
- "A failed exec leaves SIGPIPE ignored" is tested for the supervisor only; the pane process's restore after its own failed exec is by review. The 5 s hold timeout of "A child that failed to start does not hold up a reload" has no test of its own (by review): the test shows the next reload going through.
- The pidfd wait is Linux-only; elsewhere an inherited child is waited on a blocking thread.
