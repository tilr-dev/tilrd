# Use cases and tests

Each use case is a test that starts a real server, connects to it over a
WebSocket as a client, and checks what the shell in a pane sees. The tests live
in `crates/tilrd/tests/`, the shared harness in `tests/common/mod.rs`; the tests
of the client `tilr` live in `crates/tilr/tests/` (they run `tilr`, which starts
the `tilrd` built next to it).

Run: `cargo nextest run --workspace --features tilrd/failpoints --locked`; on Linux from
another OS, `scripts/linux.sh`. Use cases with a failure halfway through
(marked †) make something go wrong at a given place in the code through
failpoints (`crates/tilrd-common/src/fail.rs`) and are compiled only with that feature.

The test's name is the statement of the use case.

`python3 scripts/check_use_cases.py` checks backticked names in every Test column
against Rust source declarations and `uc_NNN.py::function` scenario functions.
It reads gated tests on both platforms without running them. The Cargo
`use_cases` suite runs this check and invalid-reference fixtures, so CI and
`bin/check` reject a missing name with its documentation line number.

## Test reference map — `tests/use_cases.rs`

| Use case | Test |
|---|---|
| Every test name in this map exists in the repository | `use_cases::every_use_case_test_reference_exists` |
| Missing Rust and Python names, wrong module paths, and declarations found only in comments or strings are rejected with the documentation line | `use_cases::missing_use_case_test_references_are_rejected` |

## Linux build scripts — `tests/linux_script.rs`

| Use case | Test |
|---|---|
| Two worktrees with the same basename overlap builds without replacing each other's binaries; targets are reused through symlinks, separated by platform, and used by release copying; commands use their own built image and a failed build starts no command | `parallel_worktrees_keep_their_linux_build_outputs` |

The script integration fixture uses a Docker stand-in in the cargo suite. Run
`python3 scripts/test-linux.py --docker` to compile the two fixture binaries in
real Linux containers with the same FIFO barrier.

## Test harness — `tests/harness.rs`

| Use case | Test |
|---|---|
| A failed async or blocking log wait, or a panic with a poisoned log, preserves diagnostics and cleans up the server without aborting the test process | `a_failed_log_wait_unwinds_and_cleans_up_the_server` |

## Connection and panes — `tests/panes.rs`

| Use case | Test |
|---|---|
| HelloAck reports stable with no channel key and stable/beta from server.toml, keeping the protocol and build versions | `hello_reports_the_configured_update_channel` |
| A pane whose command does not exist reports a create-pane error only to its creator, stays out of pane lists and allows another creation | `a_pane_whose_command_cannot_start_is_reported_to_its_creator` |
| A bell reaches greeted clients that do not watch the pane | `a_bell_in_an_unwatched_pane_is_reported` |
| Bells within a second are dropped, and the next second permits a bell; a bell's `PaneActivity` late after the frame that shows its output (failpoint `forward-pane-activity`) still comes | `bells_are_reported_once_a_second` (`failpoints`) |
| BEL ending an OSC title sequence is not reported as activity | `a_bel_ending_an_osc_is_not_reported` |
| Shell readiness ignores a prompt frame from another subscribed pane and waits for the intended pane | `reconnect::shell_readiness_ignores_prompts_from_other_panes` |
| Opening a fresh test pane waits for the first shell prompt, even when startup is explicitly held; the first command produces an exact output row | `reconnect::opening_a_fresh_pane_waits_for_the_first_shell_prompt` |
| A foreground job returning control to its shell reports command completion | `a_finished_foreground_command_is_reported` |
| Typing at the prompt reports no activity | `typing_at_the_prompt_reports_nothing` |
| The client says hello, the server reports its protocol version (1), the features it can be run without (`clipboard`, `files`, `host-events`, `agent`, `exec`) and its clipboard limit | `hello_announces_the_clipboard_and_its_limit` |
| A client with another protocol version (newer: 2, none: 0) gets an error naming both versions ("this server speaks 1"), and the connection is closed | `a_client_built_for_another_protocol_version_is_turned_away` |
| The first thing a client gets is the answer to its `Hello`: pane lists are not sent to it before, and after that it gets them like everyone else | `the_first_thing_a_client_hears_is_the_answer_to_its_hello` |
| A client that does not start with `Hello` gets an error and is disconnected; its input never reaches the shell | `a_client_that_skips_hello_is_turned_away` |
| A browser page connects only from an allowed origin; programs without `Origin` get through | `a_browser_page_connects_only_from_an_allowed_origin` |
| The configuration file (`server.toml`) names the allowed origins and `--allow-origin` replaces its list; a file that does not parse, or names an unknown key, stops the server from starting and says where it is | `the_configuration_file_names_the_allowed_origins` |
| A pane without a command runs the user's login shell (`$0` is `-zsh`, `-bash`, `-sh`), with `SHELL`, `HOME`, `USER`, `LOGNAME` set and the server's tools (`$TILR_SHIMS`) still reachable after the login profile | `a_pane_without_a_command_runs_the_users_login_shell` |
| A command in a pane runs and its output is visible; the shell's exit code reaches the client | `a_pane_runs_commands_and_reports_how_its_shell_exited` |
| A shared test clock gives exact creation time, then subscription and input each update `used_at_ms` to the test's next value; a frame built at a fixed clock value still has positive `build_us` | `used_at_ms_follows_subscribe_and_input` (`failpoints`) |
| A pane opens in the home directory if the client named no directory or one that does not exist on the server; in the named one if it exists | `a_pane_starts_in_the_home_directory_unless_given_one_that_exists` |
| Closing a pane ends its shell | `closing_a_pane_ends_its_shell` |
| Closing a pane whose shell runs a foreground job that ignores SIGHUP: `PaneExited` within 3 s, the job killed | `closing_a_pane_ends_a_foreground_program_ignoring_sighup` |
| A pane's program that ignores SIGHUP (and reads no input): gone once the stopped server's pane process has exited | `a_shell_ignoring_sighup_is_ended_when_the_server_stops` |
| A foreground job of the pane's shell that ignores SIGHUP: gone once the stopped server's pane process has exited | `a_foreground_program_ignoring_sighup_is_ended_when_the_server_stops` |
| A `nohup … &` job in the background outlives the server, as an SSH hangup leaves it | `a_nohup_background_job_is_left_when_the_server_stops` |
| Two clients watch one pane and both type into it | `two_clients_watch_and_type_into_the_same_pane` |
| A client left: the pane lives on, the others get an updated list | `a_client_that_leaves_does_not_take_the_pane_with_it` |
| A client unsubscribed: it gets no more frames | `a_client_that_stops_watching_gets_no_more_frames` |
| A resize reaches the terminal the shell sees | `resizing_a_pane_resizes_the_terminal_the_shell_sees` |
| An unknown message type is ignored | `a_message_type_the_server_does_not_know_is_ignored` |
| A malformed packet gets an error, the connection stays | `a_malformed_packet_gets_an_error_and_the_connection_stays` |
| Asking for a pane that does not exist gets an error; so does a name that is not a UUID | `asking_for_a_pane_that_does_not_exist_gets_an_error` |
| A pane has its own UUID: the shell sees it in `$TILR_PANE`, the pane process on its command line (`pane --id <uuid>`), where the size is given only if it is not 80×24 | `a_pane_is_told_apart_by_its_id_in_its_shell_and_in_ps` |
| A pane's process title follows its shell pid, OSC 7 directory and foreground command, then returns to the shell after Ctrl+C | `the_pane_process_title_follows_the_directory_and_the_command` (`failpoints`) |
| The pane title follows a pipeline member that keeps reading the terminal after its leader exits | `the_pane_process_title_follows_a_surviving_pipeline_member` (`failpoints`) |
| A silent exec in the foreground group updates the process title without changing the leader pid | `the_pane_process_title_follows_exec_in_the_same_foreground_group` (`failpoints`) |
| Reload preserves start arguments and restores the pane process title with the same shell and directory | `the_pane_process_title_is_set_again_after_a_reload` (`failpoints`) |
| Titles are cut to the available area and moving the environment preserves its values | `title::tests::a_title_is_cut_to_the_area`, `title::tests::the_environment_is_unchanged_after_the_move`, `title::tests::a_moved_environment_entry_keeps_the_contiguous_prefix` |
| A live member supplies the foreground command after the group leader exits | `title::tests::a_surviving_group_member_supplies_the_command` |
| An unreadable command line falls back to a process name, including a lone zombie leader's name on Linux (`?` on macOS), and an empty group shows `?` | `title::tests::a_leader_that_is_gone_is_shown_as_a_placeholder`, `title::tests::a_zombie_leader_is_named_by_its_process` (Linux), `title::tests::another_users_leader_is_named_by_its_process`, `title::tests::a_lone_zombie_leader_is_shown_as_a_placeholder` (macOS) |
| `tilrd ps` (for users, `tilr ps`) shows the panes of a running server: id, pid, size, command | `ps_lists_the_panes_of_a_running_server` |
| The Tilr app's health check `tilrd ps --url <url> --server-version` against a stopped server: exits non-zero within 5 s and prints no version | `ps_server_version_fails_when_nothing_listens` |
| A server has its own id, the same after a restart; another server has another one | `a_server_keeps_its_id_when_it_restarts` |
| A server started by a service manager (`NOTIFY_SOCKET`, `LISTEN_*`, `WATCHDOG_*` set) still says `READY=1`, but its panes do not get those variables | `a_pane_does_not_get_the_service_managers_variables` |
| A test holds the outer login shell in its SIGHUP trap after terminal hang-up, checks the server while held, releases it and awaits its exit before reconnecting | `a_test_holds_the_login_shell_after_hangup_and_releases_its_exit` (`failpoints`) |

## Unix socket for local clients — `tests/local.rs`

| Use case | Test |
|---|---|
| The server tells systemd `READY=1` on `$NOTIFY_SOCKET` once it listens (`Type=notify`) | `a_service_manager_is_told_when_the_server_is_ready` |
| The server listens on a Unix socket (directory 0700, socket and lock 0600, the pid in the lock; a `Hello` without a token is accepted, `tilrd ps` goes through the socket) and by default on TCP at 127.0.0.1 | `the_socket_is_the_users_alone_and_asks_no_token` |
| `--no-listen`: the socket only; `--no-listen --no-socket`: the error "nothing to listen on" | `no_listen_serves_the_socket_alone` |
| A TCP port that is taken: the server does not start, the error says the port is taken and suggests `--listen`/`--no-listen`; no socket is left behind | `a_tcp_port_that_is_taken_stops_the_server_with_a_clear_error` |
| Another uid cannot connect: first the permissions keep it out, and permissions opened by hand do not help, since the server checks the peer's uid (as root only) | `another_user_is_turned_away_even_where_the_permissions_let_it_in` |
| A socket left by a killed (SIGKILL) server is removed by the next server, which listens in its place | `a_socket_left_by_a_killed_server_is_replaced` |
| A plain file where the socket goes: a clear error, the file intact | `a_file_at_the_path_is_left_alone_with_a_clear_error` |
| Another program listening where the socket goes: a clear error, its socket intact and working | `another_programs_listener_at_the_path_is_left_alone_with_a_clear_error` |
| The lock file is a symbolic link: the server does not start, the link is not followed and its target is intact | `a_symlinked_lock_file_is_refused` |
| A path longer than `sun_path`: a clear error and an exit (`TILR_SOCKET`) | `a_socket_path_too_long_is_a_clear_error` |
| A socket directory open to others is refused at start, naming it and `chmod 700`, and left as it is (was: a non-default socket's directory kept its mode) | `a_socket_directory_open_to_others_is_refused_and_left_as_it_is` |
| A socket path in a shared directory (world-writable and sticky, like `/tmp`) is served at `<dir>/tilr-<uid>/<name>`, the directory 0700 | `a_shared_socket_directory_gets_the_server_a_directory_of_its_own` |
| Unit: the directory check names the mode and the way out, or only warns with `strict_modes` off; the shared-directory rule and its mapping on disk | `local::tests::an_open_directory_is_named_with_its_mode_and_the_way_out_or_only_warned_of`, `local::tests::a_socket_in_a_shared_directory_goes_into_a_directory_of_the_user`, `local::tests::mapped_socket_looks_at_the_directory_on_disk` |
| Eight servers started at once on one socket: exactly one is left, the others say "another tilrd" | `of_servers_started_at_once_one_serves_the_socket` |
| With TCP, a socket in use is only a warning, the server works over TCP (as the Tilr app's does); a socket named with `--socket` must work | `with_a_tcp_port_a_socket_in_use_is_only_a_warning` |
| A reload keeps the socket and the lock (the same pid, the panes in place, a second server does not get the socket) | `a_reload_keeps_the_socket_and_its_lock` |
| Stopping removes the socket and the lock | `a_server_that_stops_removes_its_socket_and_lock` |
| `RUST_LOG` is the log filter: with `debug` a connection to the socket that is not a WebSocket logs a DEBUG `websocket handshake failed`; unset or empty, `info` and no such line; an invalid value, `info` and one `RUST_LOG ignored:` | `rust_log_sets_the_log_level` |
| † SIGTERM between the socket being served and the signal handlers being installed (failpoint `supervisor-before-signals`): a clean stop (exit 0, `shutting down`), socket and lock removed | `a_sigterm_while_the_server_starts_stops_it_cleanly` |
| † The same with SIGINT (Ctrl+C on a foreground `tilrd`) | `a_sigint_while_the_server_starts_stops_it_cleanly` |
| † SIGHUP in that window: ignored, the server serves a client afterwards | `a_sighup_while_the_server_starts_is_ignored` |
| Server commands (`tilr token`) go over the Unix socket only, even with `--no-exec`; over TCP they are refused | `server_commands_run_for_local_clients_only` |
| A server on its socket alone (`--no-listen`) does not reload into an executable that cannot take the socket (`state-formats` without `unix-socket 1`) | `a_server_on_its_socket_alone_does_not_reload_into_one_that_cannot_take_it` |
| Nor does a server with a TCP port and its socket: the socket would be left with nobody serving it | `a_server_with_a_port_does_not_reload_into_one_that_cannot_take_its_socket` |
| A launch held before the server runs (a FIFO-gated launcher) does not use up the time the test gives the server to get ready: that time starts at its first log line, an exit is still reported at once | `the_time_to_launch_a_server_is_not_the_time_it_has_to_start` |
| † A reload refused by the check of the successor: the same connection, new connections through the socket, the lock still held | `a_refused_reload_keeps_the_socket_and_its_lock` |
| Private test installations share warmed inodes; repeated replacements alternate them and consume the staged path | `warm_executable_links_reuse_inodes_and_replace_repeatedly` |
| The next test process reclaims warmed executable pairs of exited processes and preserves live processes’ pairs | `reload::warm_executables_do_not_accumulate_between_processes` |

## Acknowledged input — `tests/input_delivery.rs`

| Use case | Test |
| --- | --- |
| A numbered Resize publishes its applied dimensions while earlier PTY input is blocked; cumulative delivery stays pending until the program reads | `input_delivery::a_numbered_resize_updates_the_pane_list_while_pty_input_waits` |
| A resized pane's frame of the new size comes after the pushed PaneList with that size, also when the list is late | `input_delivery::a_resized_panes_frame_comes_after_the_pane_list_with_its_size` |
| A late frame of a pane dragged through sizes B, C, D goes at once when the list already says D (failpoint `forward-frame-resized`) | `input_delivery::a_resized_panes_frame_does_not_wait_for_a_pane_list_ahead_of_it` |
| A late frame of B, the pane back at A before the core listed B (failpoints `forward-frame-resized`, `forward-pane-changed`), waits only for the core's next `pane.list` | `input_delivery::a_resized_panes_frame_does_not_wait_for_a_size_the_pane_left` |
| Numbered input before Hello receives the handshake error and closes the connection even when a liveness Ping precedes Close | `input_delivery::numbered_input_before_hello_is_refused_and_closed` |
| Unit: a tilr.v1 `Subscribe` that failed (no such pane, no holder) leaves no watcher behind for a pane made later with that id; one that failed after the client subscribed again keeps the later one (`src/bus/forward.rs`) | `bus::forward::tests::a_failed_subscribe_leaves_no_watcher_behind` |
| Unit: the pane provider that declined its own reload ends its callers' sessions as `bus.connection_ended` would, their numbered identities kept as disconnected ones (`crates/tilr-panes/src/provider/serve.rs`) | `provider::serve::tests::sessions_end_when_the_provider_carries_on_after_a_reload` |
| A tilr.v1 Hello is answered at once when no pane provider runs or is on its way; pane messages are refused unavailable | `bus_terminal::a_v1_hello_is_answered_at_once_when_no_pane_provider_is_on_its_way` |
| A tilr.v1 Hello is answered at once while the instance holding pane keeps crashing (failed again after its first restart); pane messages are refused unavailable | `bus_terminal::a_v1_hello_is_answered_at_once_while_the_pane_provider_keeps_crashing` |
| A tilr.v1 client greeted before the holder of pane connects is sent its PaneList unasked and served by it once it does, without reconnecting | `bus_terminal::a_v1_client_greeted_before_the_holder_of_pane_connects_is_served_once_it_does` |
| A tilr.v1 Hello during the pane provider's own reload waits for it and gets its applied counters | `reload::a_v1_hello_waits_for_the_pane_provider_on_its_way_back` |
| An unnumbered resize from an anonymous client publishes the new pane dimensions without an input acknowledgement | `input_delivery::anonymous_unnumbered_resize_updates_the_pane_list_without_input_ack` |
| Numbered input without a stable client id returns an explicit error | `input_delivery::numbered_input_requires_a_stable_client_id` |
| All six numbered input variants naming an absent UUID or malformed pane name receive an error and terminal acknowledgement; lost acknowledgements are repeated after reconnect, reclaiming entries without discarding another pane's pending input, while unnumbered input and controls receive only errors | `input_delivery::missing_pane_input_is_rejected_and_reclaimed_across_reconnect` |
| A pane held before its Hello probe is killed; concurrent handshakes retain healthy counters and input applies once | `input_delivery::a_stuck_pane_does_not_block_other_panes_hello` |
| Completed identities finalize and lose their counters, refusing further numbered input on the old connection | `finalized_sessions_do_not_accumulate_delivery_history` |
| Expired disconnected sessions lose counters; active sessions retain them | `expired_sessions_are_removed_but_active_sessions_are_retained` |
| Internal cleanup fields cannot be forged at client ingress | `clients_cannot_forge_internal_delivery_cleanup` |
| Exec resets delivery history but preserves queued PTY bytes | `exec_resets_delivery_history_and_preserves_pending_bytes` |
| The driver drains pending input before normal disconnect finalizes its session | `session::input_delivery_tests::normal_disconnect_drains_input_before_finalizing` |
| Expiry removes delivery markers without discarding pending PTY bytes | `expiry_preserves_pending_bytes_without_stale_ack_markers` |
| Input unread in the middle of a batch is replayed after reload | `unread_input_is_replayed_after_reload_in_the_middle_of_a_batch` (`failpoints`) |
| Applied input whose acknowledgement is lost is not applied twice | `applied_input_with_a_lost_ack_is_not_applied_twice` (`failpoints`) |
| A disconnect before application replays one copy | `disconnect_before_application_replays_one_copy` (`failpoints`) |
| An old input acknowledgement cannot leave a later unnumbered resize stale | `an_old_input_ack_cannot_leave_a_later_unnumbered_resize_stale` (`failpoints`) |
| A pending Hello is superseded before the pane answers | `a_pending_hello_is_superseded_before_the_pane_answers` (`failpoints`) |

## Terminal bus commands and profiles — `crates/tilr/tests/client.rs`

| Use case | Test |
|---|---|
| With no server, profiles and every bus command report the missing server and start nothing | `profiles_and_bus_commands_require_a_running_server` |
| Without `bus.toml`, list only `panes` (up) and include connected participants | `tilr_bus_ls_lists_panes_and_participants_by_default` |
| Call a method with binary stdin, a file or a literal, select a provider and report a missing method | `tilr_bus_call_prints_the_reply` |
| Watch pane creation, changes and titles as JSON and custom payloads as base64 | `tilr_bus_sub_prints_events` |
| Start, list, reload and stop an instance and reload configuration | `tilr_bus_manages_instances` |
| Mint a restricted token, enforce its rights, revoke it, rotate the key and reject excessive lifetimes | `tilr_bus_token_mints_a_token_that_works` |
| List empty, invalid and valid launch profiles | `tilr_profiles_lists_the_profiles_of_the_server` |
| Use a profile's working directory and command, override them and report an unknown name | `tilr_new_with_a_profile_starts_in_the_profiles_directory` |
| Reconnect after losing an input reply and skip the key already applied | `attach_skips_a_key_already_applied_before_the_reply_was_lost` |

## The client `tilr` — `crates/tilr/tests/client.rs`

| Use case | Test |
|---|---|
| Version prints the configured stable/beta channel separately, preserves the app-readable server version, and starts nothing when stopped | `version_reports_the_configured_update_channel` |
| Version against an older server with no channel field prints only the client and server version lines | `version_omits_the_channel_for_an_older_server` |
| Normal detach finalizes acknowledged input | `normal_detach_finalizes_its_acknowledged_input` |
| Detach with pending input while disconnected exits promptly without finalizing | `detach_with_unacknowledged_input_while_disconnected` |
| Detach while a connected server withholds input ACKs exits promptly without finalizing | `detach_with_unacknowledged_input_while_connected` |
| The first `tilr` starts a detached server (a session of its own, not its child, with TCP on loopback), the next one connects to the same; `ls`, `ps`, `version` | `the_first_tilr_starts_a_detached_server_and_the_next_one_uses_it` |
| The TCP port is taken (the Tilr app, another user): a server started by `tilr` starts anyway, with a warning in the log, on the socket only | `a_server_tilr_starts_goes_on_without_tcp_when_the_port_is_taken` |
| Six `tilr` at once on an empty machine: one server, a second is not even started | `tilr_started_many_times_at_once_starts_one_server` |
| `tilr kill-server`: the server and the pane processes end, the socket and the lock are removed | `kill_server_ends_the_shells_and_removes_the_socket` |
| A socket left after a SIGKILL: `ls` starts nothing, `new` starts a new server | `a_socket_left_by_a_killed_server_is_replaced_by_the_next_tilr` |
| A file where the socket goes: a clear error, the file intact | `a_file_in_the_way_is_left_alone_with_a_clear_error` |
| A socket path that is too long: a clear error | `a_socket_path_too_long_is_a_clear_error` |
| A runtime directory open to group or others (0755, 0770) or a symbolic link to a private one: `new`, `ls`, `kill-server` refuse naming it and what is wrong, no server is started, nothing is made there; private again, it works (another user's directory: itests UC-03A) | `a_runtime_directory_open_to_others_or_a_link_is_refused_and_nothing_started` |
| `--socket` or `$TILR_SOCKET` in a shared directory (`/tmp` style) reaches the server at `<dir>/tilr-<uid>/<name>`, the same one the server serves; nothing is made at the path asked for | `a_socket_in_a_shared_directory_is_served_in_a_directory_of_the_users_own` |
| The lock file or `tilrd.log` is a symbolic link: `tilr new` refuses, the link is not followed and its target is intact | `a_symlinked_lock_file_is_refused` |
| `tilr token`, `tilr cloud status` run in the server; through `--connect` they are refused | `server_commands_run_in_the_server` |
| Deploy looks for a local tilrd to fetch the release and reports all three search locations if it is missing | `deploy_finds_tilrd_on_path_or_in_the_environment`, `deploy_reports_missing_local_tilrd_for_release_fetch` |
| Deploy validates a release, installs both programs over SSH and prints connection commands and the remote token; unsupported platforms and damaged archives change nothing | `deploy_through_a_stub_ssh_installs_both_and_prints_how_to_connect`, `deploy_names_a_platform_without_a_release`, `deploy_refuses_a_damaged_archive_before_sending_it` |
| Deploy requests reload even without a default-socket server; a request that fails after installation keeps both new programs and exits non-zero | `deploy_requests_reload_without_a_default_server_and_keeps_a_refused_installation`, `deploy_reloads_a_server_on_a_custom_socket` |
| Deploy obtains the persistent token before replacing an installed client whose protocol differs from the new release; a failed service install restores its previous configuration | `deploy_gets_the_token_before_replacing_an_old_protocol_client`, `deploy_restores_service_configuration_when_the_manager_refuses_it`, `deploy_restores_the_crontab_after_a_service_failure`, `deploy_does_not_start_a_daemon_before_a_failing_service_install` |
| Deploy stops a newly started service when token retrieval fails, preserves other files in shared directories, and clears abandoned staging directories | `deploy_rolls_back_service_start_when_token_fails`, `deploy_rollback_preserves_other_files_in_created_directories`, `deploy_removes_staging_left_by_an_interrupted_install` |
| Fetch-release checks a foreign-platform archive and rejects a bad checksum without executing its programs | `fetch_release_writes_a_checked_archive`, `fetch_release_refuses_a_bad_checksum` |
| Copying a private installation keeps destination writers out of unrelated forked children (FIFO-controlled Linux regression) | `copying_a_program_does_not_leak_its_writer_into_an_unrelated_fork` |
| `tilr update --cdn` runs in the local server against a loopback release feed, updates an isolated installation, and waits for the server version after reload, even after a lost reply | `conn::update_wait_tests::update_waits_for_the_version_even_if_the_first_bus_closes_after_hello`, `tilr_update_runs_the_update_in_the_local_server_and_waits_for_the_reload` |
| The release request wait begins when the server logs the update client, even with its launch held by a FIFO | `a_held_launch_of_tilr_update_does_not_use_up_the_wait_for_the_release_request` |
| The client requests no update execution timeout and keeps waiting through a day of virtual time until the command exits successfully | `conn::update_wait_tests::update_waits_for_command_exit_after_a_long_launch_delay` |
| `tilr edit` in a pane sends the request to `$TILR_SOCK` with an absolute path | `tilr_edit_in_a_pane_asks_the_server_of_the_pane` |
| In a terminal (a pty): input gets through, after a server reload the client comes back on its own, Ctrl+] d detaches, the pane stays | `attached_in_a_terminal_it_types_reconnects_after_a_reload_and_detaches` |
| The first terminal response wait begins once the socket accepts, even with the server launch held by a FIFO | `a_held_server_launch_does_not_use_up_the_wait_for_the_first_answer` |
| On initial attach and reconnect, a terminal sends its current size before Subscribe, restoring a pane resized by another client | `reconnect_restores_terminal_size_before_subscribing` |
| An attached `tilr` uses the same client id in `PaneInfo.viewed_by` before and after a server reload | `reconnects_say_the_same_client_id` |
| `tilr kill` closes a pane by id or via `$TILR_PANE`, waits for each to disappear, and reports `no panes` when none remain | `kill_closes_the_named_pane_and_the_current_one` |
| A second connection says `Hello` with an attached `tilr`'s client id (read from `PaneInfo.viewed_by`) on the same socket: `tilr` is closed as superseded (4000), prints `[superseded by another connection of this client]`, restores the terminal and exits 0 without reconnecting; the pane stays | `an_attach_superseded_by_its_own_client_id_ends` |
| `kill -TERM` of an attached `tilr`: it ends by SIGTERM, the terminal back in cooked mode (`icanon`, `echo`), cursor shown, main screen, nothing printed; the pane stays | `a_terminated_attach_restores_the_terminal` |
| A reconnect that connects but loses the connection before the pane list comes (a stand-in server on a TCP port): a failed attempt on the status line, the next one attaches and typing gets through | `an_error_right_after_a_reconnect_is_retried` |
| A reconnect to a server that closes on Subscribe before any frame (a stand-in server on a TCP port): each is a failed attempt, the waits double from 0.1 s and the attempt number counts on until a frame comes | `a_server_closing_on_subscribe_is_retried_with_backoff` |
| Ctrl+] d while a reconnect attempt waits on a server that accepts and never answers: detached at once, not after the 5 s connect timeout | `detach_works_while_a_reconnect_attempt_hangs` |
| Unit: a text copy made in the attached pane goes to the terminal as `ESC ] 52 ; c ; <base64> ESC \`, once its last chunk came; a copy cut short by a newer one, an image, and one with more data than announced are not (`src/attach.rs`) | `attach::tests::copied_text_goes_to_the_terminal_as_osc_52` |
| `tilr cloud login --help` names the same default Cloud as tilrd, `https://wss.tilr.dev` | `cloud_login_help_names_the_default_of_tilrd` |

## Access — `tests/auth.rs`

| Use case | Test |
|---|---|
| A client without the access token, or with someone else's, gets an error and is disconnected; with the token it gets in | `a_client_needs_the_access_token` |
| The token is kept in a file readable by the user only (the state directory is 0700) and survives a restart; `tilrd token` prints the same one | `the_token_is_kept_for_the_user_only_and_across_restarts` |
| A state directory left 0755 with an id and a token in it is refused at start naming the directory, its mode and `chmod 700 <dir>`, and is left 0755 (was: set to 0700); private again, the server keeps that id and token | `a_loose_state_directory_is_refused` |
| A runtime directory open to others is refused at start as the state directory is (and left as it is); a state directory that is a symbolic link is refused | `a_loose_runtime_directory_is_refused`, `a_state_directory_of_a_link_is_refused` |
| A token file open to group or others stops the server and `tilrd token`, naming the path, the mode, 0600 and `chmod 600 <path>`; a token file that is a symbolic link is refused | `a_loose_token_file_stops_the_server_and_tilrd_token`, `a_linked_token_file_is_refused` |
| `strict_modes = false` in `server.toml`: a state or runtime directory open to others starts with a warning in the log; a foreign owner, a link and the secret files' modes are still refused | `strict_modes_off_lets_a_loose_directory_start_with_a_warning`, `strict_modes_off_lets_go_of_the_directory_mode_only`, `config::tests::strict_modes_is_on_unless_the_file_turns_it_off` |
| A secret file is judged by the descriptor opened without following a link: a private file is read, a missing one is none, one open to others, a link (even to a private file) and what is not a regular file are refused | `private::tests::a_private_file_is_read_and_a_missing_one_is_none`, `private::tests::a_file_open_to_others_is_refused_with_its_mode_and_the_way_out`, `private::tests::a_link_is_refused_even_when_it_points_at_a_private_file`, `private::tests::what_is_not_a_regular_file_is_refused`, `private::tests::the_descriptor_that_was_opened_is_what_is_judged` |
| A server with `--no-auth` asks for no token and warns about it in the log | `a_server_started_without_authentication_asks_for_no_token` |
| A connection that opens its WebSocket and never says `Hello` is closed with 4002 `timeout` about 10 s later, even with `--client-timeout 0`, and the log says so; one that says `Hello` after a second stays; only `tilrd_client_drops_total{reason="no_hello"}` goes up | `a_connection_that_never_says_hello_is_closed_with_4002_and_counted_as_no_hello` |

## Outgoing WebSocket TLS — shared by Cloud control, tilrd ps, tilr --connect and tilr-driver

Unit tests in `crates/tilr-websocket/src/lib.rs`, with client wiring tests in
`crates/tilr/src/conn.rs` and `crates/tilr-driver/src/session.rs`; all clients use
the same explicit connector, including when built separately.

| Use case | Test |
|---|---|
| Only patched bundled roots and certificate verifier releases remain in the lock file | `websocket_dependencies_use_only_patched_bundled_roots` |
| The trust store contains exactly the bundled Mozilla roots | `the_trust_store_is_exactly_the_bundled_mozilla_roots` |
| Plain WebSockets retain request headers | `plain_websockets_keep_request_headers` |
| An explicit trusted root permits a TLS WebSocket handshake | `an_explicit_root_allows_a_verified_secure_websocket` |
| A configured limit lets a 17 MiB message through wss, which the default limit refuses | `a_configured_limit_lets_a_large_message_through_wss` |
| The shared connector uses the bundled trust anchors | `tests::connect_uses_the_bundled_trust_anchors` |
| The tilr client uses the bundled trust anchors (`crates/tilr/src/conn.rs`) | `conn::bundled_tls_tests::client_uses_the_bundled_trust_anchors` |
| The driver client uses the bundled trust anchors (`crates/tilr-driver/src/session.rs`) | `session::bundled_tls_tests::client_uses_the_bundled_trust_anchors` |
| Bundled roots reject an untrusted issuer | `bundled_roots_reject_an_untrusted_issuer` |
| A trusted certificate for another hostname is rejected | `an_explicit_root_does_not_allow_a_wrong_hostname` |

## tilr Cloud — `tests/cloud.rs`

In these tests the test itself plays Cloud, and `cloudflared` is a script that
records how it was started. Cloud itself is checked by its own tests, in the
Cloud repository.

| Use case | Test |
|---|---|
| Login sends an enrollment request, prints the verification link and code, and polls through pending until approved | `login_prints_the_code_and_polls_until_confirmed` |
| An approved login saves a private link file; an expired code leaves no link | `login_keeps_the_link_once_confirmed_and_an_expired_code_links_nothing` |
| Logout without a link reports it; with a link it calls Cloud and removes local state even when Cloud rejects the request | `logout_unlinks_the_machine_whether_or_not_cloud_hears` |
| Cloud revokes a link by close 4001 or HTTP 401; the tunnel stops and a new link reconnects | `a_link_cloud_revokes_stops_the_tunnel_until_linked_again` |
| When the control connection drops, the server reconnects while the same `cloudflared` keeps running | `the_control_connection_is_retried_and_the_tunnel_kept_meanwhile` |
| A failed `cloudflared` reports failure and is started again | `a_cloudflared_that_exits_is_reported_and_started_again` |
| A linked server without a TCP port logs that Cloud is disabled and makes no Cloud connection | `a_server_without_a_tcp_port_does_not_connect_to_cloud` |
| Cloud login help names `https://wss.tilr.dev` as the default API host | `cloud_login_help_names_the_default_api_host` |
| A linked server keeps its saved Cloud URL and connects to Cloud with its own token; given a tunnel, it starts `cloudflared` pointed at its own port only; tunnel revoked: `cloudflared` stopped, secret removed | `a_linked_server_gets_its_tunnel_from_cloud` |
| A server with `--no-auth` refuses the tunnel | `a_server_without_authentication_takes_no_tunnel` |
| A tunnel description that would extend the `cloudflared` config (another service) is rejected | `a_tunnel_that_would_lead_elsewhere_is_refused` |
| On a server reload the old `cloudflared` is stopped and the successor starts its own | `a_reload_replaces_cloudflared_with_one_of_the_new_server` |
| A server linked while running connects on its own; one unlinked disconnects | `a_server_linked_while_it_runs_connects_on_its_own` |
| A delayed cloudflared launch leaves the entire registration wait available (FIFO and virtual time) | `launching_cloudflared_does_not_consume_the_wait_for_registration` |
| `cloudflared` runs in a process group of its own, not the server's | `cloudflared_is_not_in_the_servers_process_group` |
| A server killed with SIGKILL leaves a `cloudflared` (one that ignores SIGTERM, so even Linux's parent-death signal leaves it): the next server on the runtime directory stops it before it starts its own, and says so | `a_cloudflared_left_by_a_killed_server_is_stopped` |
| A `cloudflared` that ignores SIGTERM is killed 3 s into a reload, which then completes; only the successor's runs | `a_cloudflared_ignoring_sigterm_does_not_hold_back_a_reload` |
| † Starting `cloudflared` panics (failpoint `spawn-unblocked`): the next reload is not held up by it and goes through; the successor starts its own | `a_panic_starting_cloudflared_does_not_hold_up_the_next_reload` |
| Unit: only a process running this runtime directory's `config.yml` is taken for a leftover `cloudflared` (`src/cloud.rs`) | `cloud::tests::only_a_process_running_this_configuration_is_taken_for_a_leftover` |
| A `cloud.json` open to others is not used: the error is logged once and `tilrd cloud status` names the path, the mode and `chmod 600` | `a_cloud_link_open_to_others_is_logged_and_status_says_so` |

## Client liveness with controlled time — `src/supervisor.rs`

| Use case | Test |
|---|---|
| A client still sends (its own `Ping`s) but no longer hears the server: it does not read and does not answer the server's pings (the direction to the client is cut); the server drops it as unresponsive, not as silent | `a_client_that_still_sends_but_no_longer_hears_the_server_is_dropped` |
| A client's Ping sender stalls for one full timeout and the server drops it as silent | `a_client_whose_ping_sender_stalls_is_dropped_as_silent` |

## Reconnecting — `tests/reconnect.rs`

| Use case | Test |
|---|---|
| A client came back: the pane is there, the first frame is the whole screen, the shell is the same | `a_client_that_reconnects_finds_its_pane_as_it_left_it` |
| What was printed while nobody watched is visible after coming back | `output_printed_while_nobody_watched_is_there_on_reconnect` (`failpoints`) |
| Input echoed before the shell starts does not attach the expected output to its initial prompt | `reconnect_output_when_input_precedes_the_shell_prompt` |
| Explicit pauses order unwatched output, accepted reconnect, subscription and full-frame enqueue | `a_test_controls_output_accept_subscribe_and_full_frame_on_reconnect` (`failpoints`) |
| A reconnected client's reads stay paused while it can send; continuous output reaches the lag decision, then explicit resume receives full-frame recovery | `a_test_pauses_socket_reads_until_reconnected_client_lags` (`failpoints`) |
| Subscribing again sends the whole screen again | `subscribing_again_sends_the_whole_screen_again` |
| Dropping a read-pause handle without resume fails the next read | `a_dropped_read_pause_fails_the_next_read` |
| Many reconnects leave no "ghost" viewers | `many_reconnects_leave_no_viewers_behind` |
| A client vanished silently (connection open, no answer to pings): the server drops it on its own, the others get an updated list; once back, the client reconnects to its pane | `a_client_that_vanishes_without_closing_is_dropped` |
| A client is silent but still there (answers pings): the connection stays | `an_idle_client_that_is_still_there_stays_connected` |
| With `--client-timeout 0` silent clients are not dropped | `a_silent_client_is_kept_when_the_timeout_is_off` |
| The server vanished silently: the client sends `Ping`, no `Pong` comes back, and the client sees it; the server comes back to life and the answer arrives | `a_client_can_tell_that_the_server_vanished_without_closing` |
| The same client (`Hello.client_id`, the same token) comes on a new connection while its old one is still open: the old one is closed at once, with code 4000 `superseded`, before the new one's `HelloAck`, without waiting for a timeout; two tabs (different `client_id`s) both live; `PaneInfo.viewed_by` holds the `client_id` and address of each viewer | `a_client_back_on_a_new_connection_supersedes_its_old_one_at_once` |
| The same `client_id` with another token: on a server with a token, refused, the old connection alive; on a server without one (`--no-auth`) another token is another user, nobody is superseded | `the_same_client_id_under_another_token_supersedes_nobody` |
| A client lags under heavy output (a small receive buffer, not reading) and the pane then goes quiet: once it reads again it gets a full frame and ends up with the pane's last screen, with nothing more printed | `a_lagging_client_gets_the_last_screen_without_new_output` |
| A delta already on its way when a client subscribes is not sent to it: its first frame is full and carries its own input echo (the pane provider's `pane.output`, which the `tilr.v1` forwarding opens on `Subscribe`) | `a_test_controls_output_accept_subscribe_and_full_frame_on_reconnect` (`failpoints`), `provider::serve::tests::a_frame_after_lag_carries_the_consumers_seq`, `provider::serve::tests::a_full_frame_queued_before_a_missed_frame_does_not_end_the_lag` |
| A server started from an SSH session (`tilrd &`) whose connection dropped: the terminal is closed and the process group got SIGHUP; the server, the pane processes and the shells live on, the client connects to the same pane; stopping the server still ends the shells | `a_server_started_from_a_terminal_outlives_the_terminal_hanging_up` |

## Clearing a pane — `tests/clear_pane.rs`

- `clearing_history_reaches_all_viewers_and_survives_reconnecting`: clearing while scrolled back sends a full blank frame to every viewer, removes history, survives reconnecting and also broadcasts when already empty.
- `clearing_only_the_screen_keeps_history`: clearing the screen returns to the live view and leaves scrollback available.
- `clearing_does_not_write_to_the_program_and_output_starts_at_home`: the running program receives no clearing bytes and its next output starts at the first cell.
- `clearing_an_unknown_pane_is_an_error`: an unknown pane receives an error and the connection remains usable.
- Screen unit test `erasing_homes_the_cursor_with_origin_mode_and_keeps_the_mode`: clearing homes the cursor even with origin mode and a scrolling region, and preserves both.

## Scrolling — `tests/scroll.rs`

| Use case | Test |
|---|---|
| Scrolling back shows history, scrolling forward returns | `scrolling_back_shows_history_and_scrolling_forward_returns` |
| "To bottom" returns to the live screen | `to_bottom_returns_to_the_live_screen` |
| Scrolling stops at the start and the end of history | `scrolling_stops_at_both_ends_of_history` |
| A key press returns the view to the bottom | `typing_returns_the_view_to_the_live_screen` |
| The scroll position is shared by everyone watching the pane | `the_scroll_position_is_shared_by_everyone_watching` |
| A client joining a scrolled pane sees the scrolled view | `a_client_joining_a_scrolled_pane_sees_the_scrolled_view` |
| New output does not move the view while history is being read | `output_arriving_while_scrolled_back_does_not_move_the_view` |
| History is there after reconnecting | `history_is_still_there_after_reconnecting` |
| History survives a server reload | `history_survives_a_reload` |
| A scrolled view stays scrolled after a reload | `a_scrolled_view_stays_scrolled_through_a_reload` |
| A line soft-wrapped from the last history row into the first screen row is still one line after a reload (made wider, it is one row) | `a_line_wrapped_across_the_history_border_stays_one_line_after_a_reload` |

## Building and publishing a release — `tests/release.rs`

| Use case | Test |
|---|---|
| A dirty tree cannot build a release; a clean release is named after the package version and commit | `a_dirty_tree_builds_no_release`, `a_release_is_named_after_the_package_version_and_the_commit` |
| Each requested platform gets its own archive and `latest`; an unknown platform is refused | `each_platform_given_is_built_with_its_own_latest`, `an_unknown_platform_is_refused` |
| Publishing requires an account ID before building, and uploads archive and checksum before `latest` with the right metadata | `publishing_without_the_account_id_does_nothing`, `publishing_uploads_the_archive_and_its_checksum_before_latest` |
| Upload-only checks each requested platform and leaves other platforms alone | `upload_only_checks_what_was_built_and_leaves_other_platforms_alone` |
| The installer (`scripts/install.sh`) is uploaded after every platform's `latest`, and not at all after a failed upload | `the_installer_is_uploaded_after_latest` |
| The updater finds and installs the archive built by `release.sh` through a local CDN | `the_layout_release_sh_writes_is_what_tilrd_update_reads` |
| Linux builds use the pinned Debian 12 image; build tools (Zig, protoc, cargo-nextest) are checksum pinned and used in CI, release builds and the container | `the_linux_build_runs_in_the_pinned_debian_12_image`, `build_tools_are_pinned_by_checksum_and_used_everywhere` |
| The Linux dev container builds the dev profile with line-tables-only debuginfo, as on the host, unless `CARGO_PROFILE_DEV_DEBUG` overrides it | `the_linux_dev_container_builds_with_line_tables_only_debuginfo` |
| CI runs every AGENTS.md gate (including MSRV and full-history secret scanning) on pull requests, pushes and merge groups of `main` and `release/**`, rejects removed gates, and smoke tests both executables | `ci_runs_every_gate_of_agents_md`, `ci_smoke_tests_both_executables` |
| AGENTS.md, README, USE_CASES.md, `scripts/linux.sh` and CI name one test command, `cargo nextest run`, and none still runs the suite with `cargo test` | `the_test_command_is_the_same_everywhere` |
| Repository documentation is available at runtime with the same contents as in the build snapshot | `repository_documentation_matches_the_build_snapshot` |
| Release tags supply build versions without generated version files; the release builds each target, checks native versions against tag/commit, and packages both executables, licenses and README with a checksum | `release_tags_supply_the_version_without_release_configuration`, `a_release_builds_and_packages_every_target` |
| Candidates run on `release/**` and stable releases on `vX.Y.Z` tag pushes; nothing merges a release back into `main` | `releases_run_only_on_release_branches` |
| A push to `release/X.Y` without a release tags the next candidate `vX.Y.Z-rc.N` (patch after a stable release, rc after the highest one, the same tag on a re-run) and refuses a branch not named `release/X.Y` | `release::releases_run_only_on_release_branches` |
| A release candidate is built, checked and attached like a release, with the tag's version in the binaries, and publishes only to the CDN beta channel | `a_release_candidate_is_built_like_a_release_and_publishes_to_beta` |
| `release.sh` builds the version `TILR_BUILD_VERSION` names, when set, instead of the one in `Cargo.toml` | `a_release_is_named_after_the_build_version_when_given` |
| The CDN job runs after assets and uploads only built platforms | `the_cdn_job_runs_after_the_assets_and_uploads_only_what_was_built` |
| The pinned macOS SDK is selected in clean worktrees and release workflows; the Zig installer checks it before downloading | `the_pinned_zig_selects_a_compatible_macos_sdk`, `the_macos_zig_installer_checks_its_sdk_before_download` |

Candidate selection also has `candidate.test.cjs` in the pinned `tilr-dev/.github`
workflow and `.github/release-workflow.test.cjs` in this repository.

## Version baked at build time — `tests/build_script.rs`, `crates/tilr/tests/build_script.rs`

| Use case | Test |
|---|---|
| The build script watches only files that exist, and `HEAD` and `logs/HEAD` of the real git directory when git names them: a repeated build in a git worktree compiles nothing, a checkout still rebuilds with the new commit | `build_script::every_watched_file_exists_and_the_git_head_is_watched` (tilrd and tilr) |

## Updating from the CDN — `tests/update.rs`

| Use case | Test |
|---|---|
| Check the default stable, explicit stable or configured beta channel: report both versions, exit 0 for equal or 2 for different (including older), request only authenticated metadata and change no installation files | `check_reports_the_configured_release_without_changes` |
| Check rejects missing pointers/manifests and invalid signatures even for the installed version, with exit 1 and no installation changes | `check_rejects_invalid_metadata_without_changes` |
| Update help describes the check flag and outcome exit codes | `check_help_describes_exit_codes` |
| `tilrd update` installs the latest release for its platform, `tilrd` and `tilr` from one archive; an explicit reload request tells a running server to reload, the shell intact | `update_installs_the_latest_release_and_the_running_server_keeps_its_shells` |
| The latest release is already installed: nothing is downloaded, the file is untouched | `update_does_nothing_when_the_latest_release_is_the_one_installed` |
| The archive does not match its checksum, does not unpack (not an archive, cut short), lacks `tilrd` or `tilr`, one of them does not run, or there is no release for the platform: nothing is installed, nothing is left next to it | `update_installs_nothing_that_fails_its_checksum_or_does_not_run` |
| The CDN misbehaves: the download breaks off halfway, a release is named but its files are not there yet, someone else's page answers instead of the CDN, nobody answers: nothing is installed | `update_installs_nothing_when_the_cdn_misbehaves` |
| The executable's directory is not writable: nothing is installed | `update_installs_nothing_when_it_cannot_write_next_to_the_executable` |
| † The updater is killed just before the swap: the executables are the old ones; the next update goes through and cleans up the unpacked release | `an_update_killed_before_the_swap_changes_nothing_and_the_next_one_tidies_up` |
| † `tilr` is already in place but `tilrd` cannot be swapped: the old `tilr` is put back (or removed if there was none) | `a_server_that_cannot_be_put_in_place_puts_the_old_client_back` |
| † Two updates at once: the release is installed once, the second waits and sees it is already there | `two_updates_at_once_install_the_release_once` |
| A legacy `app-managed.json` next to the executable: `tilrd update` installs the latest release normally and leaves the marker unchanged | `update_installs_the_latest_release_with_a_legacy_app_marker` |

### Live check on a machine — `scripts/update-test.sh`

The automated tests above go to a fake CDN. This protocol checks the real one:
it installs an old release on a machine, opens panes and updates to the latest.

```sh
scripts/update-test.sh <ssh-host> <old-version>
scripts/update-test.sh ubu-test 0.1.0-7b5740b
```

Needs: ssh access, `curl` and `sha256sum` on the machine; locally, a built
`test-client`. The test server lives in `~/tilr-update-test` on its own port,
leaves an installed tilr alone and cleans up after itself. One line per check,
`ok` or `not ok`; exit code 1 if anything did not match.

| # | Use case | What is checked |
|---|---|---|
| 1 | Install by hand | The old release downloads, matches its checksum, starts and names its version |
| 2 | Update from inside a pane, four panes open | The version is the latest; the server's pid is the same; one reload, with all panes; the shell is the same, its variable and background job are there; the counter printed with no gaps or pauses; the full-screen program stayed on screen and closes; the pane running a command instead of a shell is alive |
| 3 | Update again | "Already the latest", no reload |
| 4 | CDN unreachable | An error; the executable untouched, nothing left next to it, the server keeps running |
| 5 | Rollback by hand and update again, panes open | The panes survive the way back and forward; the server's pid is the same; the counter has no gaps across all three reloads; no refusals or errors in the log |
| 6 | Update with the server stopped | The update goes through; the server starts as the new version and opens a pane |

Not covered: a client connected at the moment of the update (the automated
tests check reconnecting); scrollback after an update; a release with another
state format; platforms other than `linux-aarch64`.

## Updating without losing shells — `tests/reload.rs`

| Use case | Test |
|---|---|
| Hyperlinks become plain text after reload; newly printed links work | `hyperlinks_are_plain_text_after_a_reload_and_new_ones_work` |
| Startup and reload sweep state files and temporary state files older than one hour, preserving recent files and unrelated old files | `stale_state_files_are_swept_at_start` |
| Unit: a controlled launch hold exceeding ten virtual seconds does not consume an opted-in compatibility probe’s execution deadline; a hold after startup still times out; ordinary and release probes include startup in the deadline | `reload::tests::delayed_state_formats_obeys_the_selected_policy` |
| A foreground command held across a reload reports completion after it is released | `a_command_running_across_a_reload_is_reported_when_it_ends` |
| Reload on a signal: the shell is the same, the screen intact, the server keeps running | `panes_survive_a_reload_asked_for_with_a_signal` |
| Replacing the executable keeps the connection until an explicit reload request; the shells survive | `replacement_waits_for_an_explicit_request_and_keeps_the_shells` |
| Explicit reload selects only its installation, including TCP-only servers, renamed binaries and paths with spaces; Linux needs no ps | `an_explicit_request_selects_only_its_installation_without_a_socket` |
| Explicit reload from another working directory reaches a server started by a relative path (`./tilrd`) | `an_explicit_request_from_another_directory_reaches_a_server_started_by_a_relative_path` |
| Explicit reload with no server starts nothing, including on Linux without ps | `an_explicit_request_with_no_server_starts_nothing` |
| The obsolete auto-reload option is rejected | `the_obsolete_auto_reload_option_is_rejected` |
| A broken new executable: no reload, the server carries on with the old code | `a_broken_executable_is_not_reloaded_into` |
| `state-formats` prints this build's formats; a new executable that reads another pane state format or omits the bus state format is refused, shells intact; a suitable executable is picked up after that | `an_executable_that_reads_another_state_format_is_not_reloaded_into` |
| † A pre-bus server (simulated by `reload-pre-bus`) writing supervisor state 2 refuses the bus build reading 3, logs the mismatch and keeps the same client and shell | `a_pre_bus_server_refuses_the_bus_build_and_keeps_its_clients_and_panes` |
| † A reload without `bus-revoked` preserves revocations and the deadlines of tokens replaced by renewal. The renewed token still works and its predecessor is refused | `a_reload_keeps_revocations_and_renewal_deadlines` |
| Unit: a successor that reads another supervisor, pane, pane provider or bus state format, cannot show it can resume (no `reload-check 1`), names no format or an unparseable one is refused with that reason; one with the same formats is accepted (`crates/tilrd-common/src/reload.rs`) | `reload::tests::check_formats_rejects_every_format_mismatch`, `reload::tests::an_executable_reading_the_same_formats_can_take_over` |
| After a reload the server and pane processes look the same in `ps` as before; the files with the handed-over state are read and removed | `a_reload_shows_in_no_command_line_and_leaves_no_file_behind` |
| A reload with no panes | `a_reload_with_no_panes_open_works` |
| A second server of the same user (on `<server_id>-<pid>.sock`) keeps its host socket across a reload: `tilr edit` in a pane from before reaches its clients | `a_second_server_keeps_its_host_socket_across_a_reload` |
| Several panes: each keeps its own shell and its own state | `every_pane_keeps_its_own_shell_across_a_reload` |
| Output arriving during a reload is not lost | `output_printed_during_a_reload_is_not_lost` |
| Input typed just before a reload reaches the shell, once | `input_typed_just_before_a_reload_reaches_the_shell` |
| Several reloads in a row | `a_server_can_reload_again_and_again` |
| A shell that exits after a reload reports its exit code | `a_shell_that_exits_after_a_reload_still_reports_its_exit_code` |
| A pane closed just before a reload, its program ignoring SIGHUP: the program is still killed at the close deadline, the pane exits | `a_closing_pane_is_still_killed_after_a_reload` |
| A pane's title, directory and creation time are kept | `the_title_and_directory_of_a_pane_are_kept_across_a_reload` |
| A program with a scrolling region and origin mode: after a reload the cursor is on the same cell and the next character lands next to the last one | `the_cursor_under_origin_mode_is_where_it_was_after_a_reload` |
| Stopping the server ends the shells | `stopping_the_server_ends_the_shells` |
| The same after a reload | `stopping_the_server_after_a_reload_ends_the_shells` |
| † A reload failed before the handover: everything as it was, even client connections intact | `a_reload_that_fails_before_the_handover_leaves_everything_as_it_was` |
| † A pane process could not reload: the pane carries on with the old code | `a_pane_that_cannot_hand_over_carries_on_in_the_code_it_has` |
| † A pane process crashed while taking over: that pane is lost (its shell ended), the others are intact | `a_pane_that_crashes_taking_over_is_lost_and_the_others_carry_on` |
| † The new version crashed after taking over: the server and all shells are lost (the limit of reloading, there is no way back); no orphaned shells are left | `a_version_that_crashes_taking_over_ends_the_server_and_its_shells` |
| † The server killed in the middle of a reload: the shells end, no orphans are left | `a_server_killed_in_the_middle_of_a_reload_leaves_no_shell_behind` |
| The stand continues waiting while the OS holds an opted-in format probe before startup | `a_held_formats_launch_does_not_expire_the_stands_wait` (failpoints) |
| † The executable replaced again while a reload was under way: no shell is lost | `a_second_atomic_replacement_before_exec_keeps_the_shells` |
| † The new version panics resuming in its check run: no exec, the same pid, connection and shell, no state or check file left | `a_successor_that_panics_resuming_is_not_reloaded_into` |
| The new version rejects the server's command line (`--socket`): no exec, the log names the argument, the socket stays | `a_successor_that_rejects_the_command_line_is_not_reloaded_into` |
| The configuration file has a key the new version refuses: no exec; with the key gone the next reload goes through | `a_successor_that_refuses_the_configuration_is_not_reloaded_into` |
| † The check run of the new version never answers: killed after 10 s, no exec, the server served clients meanwhile | `a_successor_that_never_answers_the_check_is_not_reloaded_into` |
| † A slow check run that passes: the server serves meanwhile, then reloads with the same pid | `a_successor_is_checked_while_the_server_serves_and_then_reloaded_into` |
| † A runtime-named pane check pauses until the test releases it, and the next reload needs a fresh release | `a_runtime_named_pause_holds_a_pane_check_until_released` |
| † A paused successor whose controller disconnects fails its check; the original server carries on | `a_disconnected_pause_controller_refuses_the_reload` |
| † A pane process's check of its successor fails: the supervisor reloads, that pane carries on with the old code and its shell | `a_pane_whose_successor_fails_the_check_carries_on` |
| † SIGHUP and SIGUSR1 while the successor starts, before its handlers: held for it; SIGHUP ignored, one more reload; a shell started afterwards has no signal blocked | `signals_arriving_while_the_successor_starts_are_held_for_it` |
| † SIGTERM while the successor starts: a clean shutdown (exit 0), the shells end | `a_sigterm_while_the_successor_starts_stops_the_server_cleanly` |
| † SIGINT while the successor starts: held across the exec like SIGTERM, a clean shutdown (exit 0), the shells end, socket and lock removed | `a_sigint_while_the_successor_starts_stops_the_server_cleanly` |
| † SIGTERM right before the supervisor's exec (once failpoint `reload-exec` logs that it sleeps): no thread of the old image takes it; the successor logs `SIGTERM came during the reload` and stops cleanly (exit 0), the shell ends | `a_sigterm_while_the_supervisor_execs_waits_for_the_successor` |
| † SIGTERM after the supervisor read its events a last time, before the panes detach and the exec (failpoint `reload-after-drain`): raised again before the exec; the successor logs `SIGTERM came during the reload` and stops cleanly (exit 0), the shell ends | `a_sigterm_while_the_reload_prepares_its_exec_stops_the_server` |
| † The supervisor's exec fails in `execvp` (failpoint `reload-exec-missing`), then its stderr reader goes away: the next log line does not end it (SIGPIPE ignored again), the same connection, pane and shell | `a_broken_pipe_after_a_failed_exec_does_not_kill_the_server` |
| † SIGUSR1 every 20 ms for 3 seconds across reloads, followed by an exec-fenced sentinel: keep the same pid and shell | `a_storm_of_reload_signals_costs_no_shell` |
| † 150 acknowledged SIGUSR1 signals during paused successor restoration: wait for the queued reload, keeping the same pid and shell | `signals_during_restoration_wait_for_the_queued_reload` |
| A reload into a state or runtime directory open to others is refused by the check of the successor: the old server keeps running, the directories are not changed | `a_reload_into_a_loose_state_or_runtime_directory_is_refused` |
| The pane provider reloads after the server: same process, the pane's shell and screen kept, its creator and profile too, and the outside participant reconnects with the same identity and finds its pane | `reload::a_pane_keeps_its_creator_and_profile_across_a_reload` |
| New code in the pane provider: the executable on disk replaced, the server reloads; the pane provider reloads after it into the new executable (its inode) with the same pid, the pane's shell and its variables kept | `reload::the_pane_provider_reloads_after_the_server` |
| A pane provider started afresh with the pid of one that died before its exec removes the stale `panes-<pid>.state` instead of taking it; one exec'd by its predecessor (`TILR_PANES_RESUME`, its pid) takes it once (unit tests, `crates/tilr-panes/src/provider/reload.rs`) | `provider::reload::tests::a_provider_started_afresh_removes_a_stale_state_file_of_its_pid`, `provider::reload::tests::a_provider_execd_by_its_predecessor_takes_its_state` |
| Stuck pane processes hold up the pane provider's reload for one 5 s deadline together (and the reap of the killed ones for one more), not 10 s each (unit test, `crates/tilr-panes/src/provider/reload.rs`) | `provider::reload::tests::stuck_panes_are_waited_for_within_one_deadline_together` |
| † The pane provider's successor fails its check (failpoint `panes-resume`): no exec, `Hello` again with the old code, the pane kept | `reload::failpoints::a_pane_provider_whose_successor_fails_its_check_keeps_its_panes` |
| The sandbox directories of the pane provider's panes are its own: a reload of the server keeps the one of a running pane; the provider, reloading after it, removes the stale one | `reload::pane_provider::the_sandbox_directory_of_a_pane_of_the_pane_provider_outlives_a_reload_of_the_server` |
| The panes are the built-in pane provider's by default: a reload of the server keeps them (same shell, screen and size), the provider taking them over after it | `panes_of_the_built_in_pane_provider_survive_a_reload_of_the_server` |
| † The server's reload fails before the exec (failpoint `reload-before-exec`); the pane provider, told `reloading`, reloads on its own: a `tilr.v1` client that kept its connection gets a full frame, then the shell's output (the forwarding opens `pane.output` again) | `a_client_keeps_its_frames_when_the_pane_provider_reloads_on_its_own` |
| A pane printing all the time (`yes`, a 400x200 pane) while the server reloads five times: the pane provider is kept every time, the pane and its shell too | `a_pane_printing_all_the_time_keeps_its_shell_across_reloads` |
| A program in a pane gets neither the pane provider's bus connection (no socket above descriptor 2) nor the runner's variables (`TILR_INSTANCE`, `TILR_PANES_ENV`, `TILR_BUS_*`), `TILR_CONFIG_DIR` the server's; also after a reload of the server, in the old pane and a new one | `a_program_in_a_pane_gets_neither_the_bus_connection_nor_its_variables` |
| † The same after the pane provider's own reload (failpoint `reload-before-exec`) | `a_pane_opened_after_the_providers_own_reload_gets_no_bus_connection` |

## Clipboard — `tests/clipboard.rs`

| Use case | Test |
|---|---|
| The default clipboard limit is 64 MiB. A pasted image reaches a program through Claude Code's commands, byte for byte | `a_pasted_image_reaches_a_program_that_reads_the_clipboard` |
| The clipboard is shared by all panes, the next paste replaces it | `the_clipboard_is_shared_by_all_panes_and_replaced_by_the_next_paste` |
| `--clipboard-max` overrides the configured limit. An upload that is too large is refused, and no old image comes back | `an_upload_over_the_limit_is_refused_and_leaves_no_stale_content` |
| A flag turns the clipboard off | `the_clipboard_can_be_turned_off` |
| Clipboard content expires | `pasted_content_expires` |
| OSC 52 printed in a pane reaches the client watching it that takes copies (`"clipboard-write"`) with the pane, `text/plain;charset=utf-8` and the text, and becomes the clipboard another pane pastes; a watcher without `"clipboard-write"` and a client watching another pane get nothing | `osc_52_in_a_pane_reaches_the_watching_client` |
| `xclip -selection clipboard -t image/png -i` in a pane: the client gets the image byte for byte, `wl-paste -t image/png` in another pane prints it; `wl-copy TEXT` and `wl-copy` from stdin copy | `xclip_in_a_pane_reaches_the_watching_client` |
| A 1 MiB copy comes in 4 chunks of one transfer; an 8 MiB copy to a client that reads nothing is cut short by the next copy and never gets its last chunk (a 9 MiB read taking turns with it in the bulk lane ends first) | `a_large_copy_comes_in_chunks_and_a_newer_one_replaces_it` |
| `--no-clipboard`: OSC 52 in a pane is not sent to a client that takes copies | `nothing_is_copied_to_clients_with_the_clipboard_turned_off` |
| Reusing an inode for different bytes or a different MIME type cannot forward the replacement under the old pane. A request without SHA-256 fails explicitly and sends nothing | `stale_and_legacy_shim_requests_never_forward_the_current_copy` |
| Unit: `[clipboard] max_bytes` accepts integer bytes and rejects invalid sizes (`src/config.rs`) | `config::tests::clipboard_limit_accepts_bytes_and_reports_invalid_sizes` |
| A 1 KiB limit in `[clipboard] max_bytes`: `TILR_CLIPBOARD_MAX` is 1024 in the pane; `xclip -i` of 2 KiB exits 1 with `too large: 2 KB, the clipboard takes at most 1 KB` and the clipboard keeps what it held; an OSC 52 copy of 2 KiB is dropped with a log line and not sent | `a_copy_over_the_limit_is_refused` |
| A copy no client takes: `xclip -i` exits 0 without running a real `xclip` later on `PATH`, the copy is the clipboard until `--clipboard-ttl`, and a client that subscribes later is not sent it; the next copy starts only after that client's subscription is ready (registration held with a pause hook) | `a_copy_nobody_takes_stays_in_the_shared_buffer` |
| Unit: `xclip` copy requests (`-i` or no `-o`, `-t`, files, `-rmlastnl`; the primary selection is not ours) (`src/clipboard.rs`) | `clipboard::tests::xclip_copy_requests` |
| Unit: `wl-copy` requests (`-t`, `--type=`, `-n`, text arguments, `--`; `--primary` and `--clear` are not ours) (`src/clipboard.rs`) | `clipboard::tests::wl_copy_requests` |
| Unit: a copy over the limit is refused with its whole size, from text or files (`src/clipboard.rs`) | `clipboard::tests::copies_over_the_limit_are_refused` |
| Unit: OSC 52 (BEL and ST) and OSC 1337 Copy to the clipboard are reported as copies of `text/plain;charset=utf-8`; the primary selection, reads and clearing are not (`crates/tilr-screen/src/ghostty.rs`) | `ghostty::tests::osc_52_is_reported_as_a_clipboard_write` |

## Files and `tilr edit` — `tests/files.rs`

The files protocol (`Fs*`, feature `"files"`) and host events (`HostEvent`,
feature `"host-events"`): a program in a pane asks the client to open something
through the server's socket.

| Use case | Test |
|---|---|
| The client sees the `files` feature and the limit; directory listing: the path without links, entries by name, type, size, mode, time; a link is shown as a link with its target's type, a broken one as `other`; `stat` does not follow a link, the root can be looked at; listing through a link and through `..`; errors go in the answer to the request | `a_client_lists_a_directory_and_looks_at_its_entries` |
| A name that is not UTF-8 (Linux only): in a listing, a string with U+FFFD and the exact bytes in `name_bytes`, which a UTF-8 name does not have; by its bytes (`path_bytes`, `from_bytes`/`to_bytes`) the file is read, `stat` answers with the path's bytes, it is renamed and deleted | `a_name_that_is_not_utf8_is_listed_with_its_bytes_and_named_by_them` |
| A file is read in chunks, whole and in parts (offset/length); past the end: empty; more than the limit at once: refused, in parts: allowed | `a_file_is_read_in_chunks_whole_or_in_part` |
| Writing in chunks: a new file (`create`), replacing (`truncate`, the mode kept), writing through a link; already exists / no file / a directory / over the limit / less or more data than announced: refused, the file untouched; the client left mid-write: the file is as before, no temporary file | `a_file_is_written_whole_or_not_at_all` |
| A client that answers only the latest of the pings it has read (as RFC 6455 allows), with `--client-timeout 1` so liveness pings come between the bulk window's marks: a 16 MiB file still arrives whole, the bulk window does not stall | `a_client_answering_only_the_latest_ping_gets_the_whole_file` |
| A directory is created; renaming a file and a directory, over an existing one: refused; deleting a link does not touch its target; a non-empty directory is deleted only with `recursive` | `directories_are_made_entries_renamed_and_deleted` |
| Watching a directory: creation, change and deletion arrive as `FsChanged`; a save through the protocol is one change of the file, the temporary file is not seen; subdirectories are not watched; after `FsUnwatch` no changes | `a_watched_directory_reports_what_changes_in_it` |
| A watched save's `FsChanged` MODIFY and its write acknowledgement may arrive in either order, the change even before the acknowledgement: the client receives both | `a_watched_save_can_be_reported_before_its_ack` (`failpoints`) |
| Nothing outside `roots`: `..`, a link leading out (listing, reading, writing, watching), a foreign path: "outside", not even existence outside is revealed; a root cannot be deleted or moved; a link inside itself can | `nothing_outside_the_shared_directories_is_served` |
| `readonly = true`: looking and reading are allowed; write, mkdir, rename, delete are refused, nothing changes on disk | `a_read_only_server_shows_files_but_changes_nothing` |
| `--no-files` and `[files] enabled = false`: no feature, `fs_max_bytes` 0, requests get no answer and have no effect, the connection is alive | `files_can_be_turned_off` |
| In a pane: `$TILR_PANE`, `$TILR_SERVER` (the server id) and `$TILR_SOCK` (the socket); `tilr edit notes.md` reaches every client watching the pane as a `HostEvent` with an absolute path; `tilr open URL -- args`, `--kind`; other `tilr` commands go to the next `tilr` on PATH | `tilr_edit_in_a_pane_asks_the_clients_watching_it_to_open_the_file` |
| Nobody watching the pane, or only a client that did not say `"host-events"` in `Hello.features` (one built before them, which is not counted as a recipient): "no tilr client attached", exit code 1; outside a pane: "not inside a tilr pane", exit code 1; a foreign pane: "no such pane"; non-JSON: `bad request`; a stopped server removes the socket | `tilr_edit_fails_with_no_client_watching_or_outside_a_pane` |
| One user's two servers (one state directory, so one server id) each keep a host socket: the first `<server_id>.sock`, the second `<server_id>-<pid>.sock`; `tilr edit` in a pane of each reaches its own clients, and stopping the second leaves the first one's socket | `two_servers_of_one_user_keep_their_host_sockets` |
| A second server of the same user starting (three times) never takes `$TILR_SHIMS/tilr` away from the first one's pane, `tilr edit` there still works, and the first server logs no refused connection for the second one's probe of its host socket | `a_second_server_starting_leaves_the_first_ones_panes_their_tools` |
| Unit: links in `bin/` replaced over and over (two executables in turn) are never missing for a reader, nothing is left beside them, a right one is not touched and one left out is removed (`src/clipboard.rs`) | `clipboard::tests::the_shims_are_never_missing_while_another_server_installs_them` |

## SOCKS proxy — `tests/socks.rs`

| Use case | Test |
|---|---|
| The Unix socket refuses the SOCKS WebSocket path with HTTP 404 both with the proxy enabled and disabled; TCP still serves SOCKS when enabled | `the_socks_path_is_not_served_on_the_unix_socket` |
| A page over the WebSocket `/socks` with the token in `Authorization: Bearer` reaches a service on the server's loopback (IPv4), there and back, more than one message included | `a_page_reaches_a_loopback_service_through_the_socks_websocket` |
| The token in `?token=`; the name `localhost` is resolved on the server | `a_page_that_cannot_set_headers_gives_the_token_in_the_query` |
| `pb.localhost`, `nonexistent.LocalHost`: the server's loopback, no DNS | `any_name_under_localhost_is_the_servers_loopback` |
| No token or someone else's: 401; a server with `--no-auth` asks for no token | `the_socks_websocket_needs_the_access_token` |
| A page from a foreign origin: 403, as for the main protocol | `the_socks_websocket_comes_only_from_an_allowed_origin` |
| Without `--socks` there is no proxy: `/socks` is 404, raw SOCKS is disconnected, the main protocol as before | `the_proxy_is_off_unless_asked_for` |
| `socks = true` in the configuration file turns the proxy on | `the_configuration_file_turns_the_proxy_on` |
| Raw SOCKS5 on the same port: the password is the token; a wrong password: 0x01; no password: 0xFF | `a_raw_socks_client_gives_the_token_as_its_password` |
| Raw SOCKS5 on a server with `--no-auth` asks for no password | `a_raw_socks_client_of_a_server_without_authentication_needs_no_password` |
| BIND: 0x07; a closed port: 0x05, then the WebSocket is closed with 1000 | `only_connect_is_served_and_a_refusal_is_reported` |
| A text message closes the WebSocket with 1003 | `a_text_message_closes_the_socks_websocket` |
| Several sessions run in parallel, one that never finishes its handshake holds no one up, the terminal works | `socks_sessions_run_side_by_side_with_the_terminal` |
| A raw client that sends its greeting but no request is closed when the shared test clock advances by ten seconds | `a_session_that_does_not_say_where_it_goes_is_closed` (`failpoints`) |

## SSH agent — `tests/agent.rs`

Agent forwarding as with `ssh -A` (feature `"agent"`): every pane has its own
socket in `SSH_AUTH_SOCK`, and a program talks through it to the agent on the
client's side in a `StreamOpen` / `StreamData` / `StreamClose` stream.

| Use case | Test |
|---|---|
| With 64 agent streams open, a 65th socket closes without a StreamOpen; freeing one slot restores forwarding | `a_65th_stream_is_refused` |
| The server announces the `agent` feature; with `--no-agent` and `agent = false` it does not, there is no socket, `SSH_AUTH_SOCK` in the pane is empty | `the_agent_is_forwarded_unless_turned_off` |
| In a pane `SSH_AUTH_SOCK` points at its own socket (`agent/<pid>/<pane>.sock`, 0600, directory 0700); every pane has its own; the pane closed: no socket | `a_pane_has_ssh_auth_sock_pointing_at_its_own_socket` |
| A program connected: the client gets `StreamOpen` (`ssh-agent`, the pane); bytes go both ways, more than one message too; the program closed: `StreamClose`; the client closed: the program reads what was sent and gets the end; data for a closed or foreign stream is ignored | `a_program_talks_to_the_agent_of_the_client_through_the_panes_socket` |
| The pane is watched by a client without `agent`, the client with `agent` does not watch it or unsubscribed: the connection is closed at once, the clients get nothing | `with_no_agent_client_attached_the_program_finds_no_agent` |
| The agent client disconnected mid-stream: the program reads the end; the next client serves the same socket | `the_program_reads_the_end_when_the_agent_client_disconnects` |
| Two clients with `agent`: the stream goes to the one that subscribed last (a client without `agent` does not count); it unsubscribed: the first gets it | `the_client_that_subscribed_last_serves_the_agent` |
| Reload: an open stream ends, the socket at the same path accepts again and leads to the reconnected client | `the_panes_socket_works_after_a_reload` |
| Agent sockets left by a server killed with SIGKILL are removed when the next one starts; the live sockets of another server stay | `the_sockets_a_killed_server_left_are_removed_when_the_next_starts` |
| A client subscribed to a pane before the core heard of it from the pane provider (failpoint `forward-pane-created`: no socket yet); once the core takes the pane in, the socket is made and that client serves the agent | `a_client_that_subscribed_before_the_agent_socket_was_made_serves_it` (failpoints) |
| The owner closes during server startup while the old SIGTERM handler is in flight, and the server exits normally | `the_owner_can_stop_a_server_while_signal_handlers_are_installed` (failpoints) |
| A second server of the user starts next to a live one: it does not connect to the live one's agent sockets (no stream for its client, no refused connection logged) nor remove them | `a_server_starting_leaves_the_agent_sockets_of_a_live_one_alone` |

## Exec — `tests/exec.rs`

A program on the server's machine without a pane and without a shell (feature
`"exec"`): `ExecStart` → `ExecStarted`, output in `ExecOutput` (1 is stdout, 2
stderr), `ExecExit` at the end; `ExecInput` (acknowledged by `ExecInputAck`),
`ExecSignal`, `ExecCancel`. The program leads a process group of its own, and
nothing in the group outlives the exec.

| Use case | Test |
|---|---|
| Input after EOF, without stdin enabled, or from another client is ignored while the exec continues and the owner can still supply input | `input_that_is_not_wanted_is_ignored` |
| The server announces the `exec` feature; with `--no-exec` and `exec = false` it does not, `ExecStart` is answered with `ExecStarted` `exec_id` 0 and error `exec is turned off`, the connection is alive | `exec_is_offered_unless_turned_off` |
| stdout and stderr apart, the exit code; arguments as given (`$HOME`, `*`, `` `id` ``, a space are not expanded); the directory and the environment, without a directory the home one; without stdin the program reads the end; no program, an empty `argv`, no directory, an environment entry that is not `NAME=value`: refused in `ExecStarted.error`; the start, the end and the refusal are logged | `a_program_runs_without_a_shell_and_its_outputs_come_apart` |
| An exec does not get the service manager's variables (`NOTIFY_SOCKET`, `LISTEN_*`, `WATCHDOG_*`) the server was started with; its own `env` may still set them | `an_exec_does_not_get_the_service_managers_variables` |
| Killed by a signal (its own SIGTERM, a SIGINT from the client to the group): `signal`, code 0 | `the_signal_that_killed_a_program_is_reported` |
| A time limit of 0.5 s: `timed_out`, SIGKILL, under 3 s; neither the program nor its background child is left | `a_time_limit_kills_the_program_and_its_children` |
| `ExecCancel`: `cancelled`, the program and its child killed at once | `a_cancelled_program_ends_at_once_with_its_children` |
| The program exited, leaving a background process in its group that holds stdout: the exec ends with it, the process is killed | `what_a_program_leaves_running_in_its_group_goes_when_it_exits` |
| The program exited, leaving a process outside its group (`setsid`) that writes to stdout without pause (`yes`): `ExecExit` within 3 s; its slot is free, 64 execs start afterwards | `a_process_outside_the_group_that_keeps_writing_does_not_hold_the_exec` |
| The shell exited, a process outside its group holds stdout and writes now and then: `ExecCancel` ends the exec within 1 s, `cancelled` | `a_cancel_during_the_drain_ends_the_exec_at_once` |
| stdin: empty and closed is the end of file; 8 MiB in chunks within the window by acknowledgements arrive whole; a client more than 4 MiB ahead of a program that does not read: the exec is killed, `reason` `input overrun` | `stdin_reaches_the_program_and_is_acknowledged` |
| 32 MiB of output: while the client does not read, the program waits (has not finished writing); then everything whole and in order, stderr apart, the exit after the output | `a_large_output_arrives_whole_in_order_and_holds_up_a_slow_client` |
| Eight 1 s execs together take about a second, each with its own output; a pane works alongside | `execs_run_side_by_side_with_the_panes` |
| The client left: its programs and their children are killed, `client gone` in the log | `a_client_that_goes_takes_its_programs_with_it` |
| Reload: a running exec is killed with its group, the client gets `ExecExit` with `reason` `reload` and the output before it before the connection closes; after reconnecting exec works | `a_reload_ends_the_programs_and_their_clients_hear_why` |
| Reload while the client reads none of an exec's output (`cat /dev/urandom`, its lane full): the server gives up waiting for the exec; once the client reads again, the last message of that exec is `ExecExit` `reason` `reload`, no output after it | `an_exec_given_up_at_a_reload_ends_with_its_exec_exit` |

## Metrics — `tests/metrics.rs`

The client measures input latency itself, without synchronising clocks: it
tags input with `ClientMessage.seq` = `HelloAck.seq_base` + n and waits for the
frame whose `Frame.last_input_seq` is that number (the last credited input,
from any client); `Frame.timing` in the frame is the time spent inside the
pane process. The server's counters are at `GET /metrics`.

| Use case | Test |
|---|---|
| Exact controlled durations distinguish parse, build and previous-frame encode; invisible output accumulates reads, bytes and wait time, while ignored clicks have zero output and wait | `the_timing_fields_measure_what_they_say` (`failpoints`) |
| A fixed test clock assigns distinct parse/build/encode durations; parse accumulates across two invisible reads and a visible read, and changing the configuration leaves encode reporting the previous frame | `frame_stage_durations_are_controlled_per_operation` |
| Before any input `last_input_seq` = 0; frames after input with `seq` carry it, `timing` is always there, `build_us` > 0, a frame with output has `output_bytes` and `reads`; input without `seq` does not disturb the number; a `Scroll` with `seq` that moved nothing gets its own frame; a client numbering from 1 without `seq_base` works | `a_frame_names_the_input_it_shows_and_how_it_was_made` |
| A no-op scroll while output is accumulated: one frame carries the scroll seq and the changed output; after the final prompt, another no-op scroll gets an empty frame | `a_no_op_scroll_frame_includes_accumulated_output` |
| Input that changed nothing on screen with no pending output (a click without mouse tracking, an empty `RawInput`): a frame with no rows carrying its `seq`, the same cursor, size and modes; input without `seq` gives no frame | `input_that_changes_nothing_is_answered_with_an_empty_frame` |
| Reconnecting (a page reload): the new `seq_base` is greater than the old one; the full frame carries the old connection's number, not its own; input of the new one carries its number | `a_client_that_reconnects_tells_its_input_from_before` |
| Two clients on one pane: each has its own `seq_base`, both see the numbers of both, in order | `two_clients_on_one_pane_each_see_their_own_input` |
| `Scroll` is credited at once, although keyboard input is still waiting for the pty (1 MiB in a pty with no reader) | `a_scroll_is_credited_while_key_input_waits_for_the_pty` |
| Server reload: `last_input_seq` and input waiting for the pty survive it, the input is credited after, `input_us` counts from receipt, the time the reload is held between the state snapshot and the successor taking over included; connection numbers carry on | `the_last_input_and_input_still_waiting_survive_a_reload` |
| `/metrics` with no token, with a wrong one (in `?token=` and in `Authorization`): 401; a foreign origin: 403; with the token either way: 200, `text/plain; version=0.0.4`; the main protocol on the same port as before | `metrics_ask_for_the_access_token` |
| A server with `--no-auth` asks for no token for `/metrics` when `Host` is localhost, `127.0.0.1`, `[::1]` (with or without a port) and `Sec-Fetch-Site` is not cross-site | `metrics_need_no_token_on_a_server_without_one` |
| Without a token: `Sec-Fetch-Site: cross-site`, a foreign `Host` (DNS rebinding) or no `Host`: 403; with a token, the token decides | `without_a_token_metrics_are_for_this_machine_only` |
| A request that arrives in pieces (the request line and the empty line split) | `a_metrics_request_may_come_in_pieces` |
| After input and frames: the pane's frame, byte and input counters, the routing and loop-lag histograms, CPU and memory of the supervisor and the pane process | `metrics_count_frames_input_and_routing` |
| `/metrics` without a pane provider does not wait for one and carries another instance's `metrics.text` | `bus_terminal::metrics_carry_an_instances_text_without_a_pane_provider` |
| An instance whose `metrics.text` never answers loses its own text only: the pane provider's families are in the scrape | `bus_terminal::a_stalled_instance_does_not_take_the_others_metrics_away` |
| An old connection superseded by the same client is counted in `tilrd_client_drops_total{reason="superseded"}` | `metrics_count_the_clients_let_go_and_why` |
| A wrong-token Hello is refused without a drop | `metrics_count_the_clients_let_go_and_why` |
| A lagging client (a small receive buffer, not reading, a stream of output in the pane): its frames are skipped (`tilrd_pane_frames_skipped_total`); once it has read up it gets a full frame and the end of the output; its input, whose echo was in a skipped frame, arrives in the full frame's `last_input_seq`; it is not dropped | `a_client_that_lags_skips_to_the_latest_screen_and_still_gets_its_echo` |

## Test infrastructure — `tests/cleanup_stand.rs`

| Case | Check |
|---|---|
| After a test-owned server sends `READY=1`, interrupt its test by SIGTERM and by a controlled timeout; check its exact PID and macOS `pgrep`, report survivors, and clean the owned process group even on failure | `cleanup_stand::server_ready_then_wait_for_interruption` (ignored; run by `scripts/test_server_cleanup_stand.py`), `scripts/test_server_cleanup_stand_selftest.py` |
| Test-process panic (including before startup output is parsed), SIGTERM and forced timeout stop owned supervisors, panes and shells, for original and copied executables | `cleanup_stand::owned_servers_exit_after_panic_signal_and_timeout` |
| A panicking client test stops its copied daemon even after its command socket is removed | `client::a_panicking_test_stops_its_copied_daemon_without_a_command_socket` |
| Dropping a live terminal client, normally or during panic, terminates and reaps it | `client::terminal_drop_reaps_its_client_even_during_panic` |
| An executed child inherits no extra tty descriptors while another test PTY is open | `client::terminal_children_do_not_inherit_pty_descriptors` |
| A hung descriptor probe is killed and reaped at its deadline, with its output preserved | `client::hung_pty_descriptor_probe_is_killed_and_reaped` |

## Not covered

- `tilr` and a socket served by another uid (refused before a byte is sent): it
  takes a second user, so it is itests UC-03A (and UC-034); the directory
  checks themselves are unit tests in `tilr-proto` (`local.rs`), the token
  that goes to loopback targets only one in `tilr` (`target.rs`).
- Client: the web client's behaviour on a dropped connection (automatic
  reconnect, back into the same pane) is checked by hand only. The web client
  does not send `Ping` yet.
- A slow client that the server drops for a full queue (1024 packets): with
  frames skipped, only a stream of packets other than frames fills it;
  end-to-end slow-network use cases are itests UC-043, UC-049.
- A reload while a full-screen application (vim, htop) is open in a pane:
  there are unit tests of the screen snapshot, no end-to-end use case. The
  unit tests also cover a cursor waiting to wrap at the last column, the
  cursor and left/right margins under origin mode, and kitty images whose top
  row is in the history (`ghostty::tests`), which no end-to-end use case
  checks.
- A reload while a pane is being created.
- An update when the disk is full: here only a non-writable directory is
  checked, and that test does not run as root (in a container); a full disk
  while downloading and while writing state is itests UC-065. That a state
  file is written whole or not at all (a temporary next to it, a rename), and
  that a failed write leaves nothing, is checked by the unit tests in
  `reload.rs`.
- The new version crashes after the handover, having passed its check run:
  the server and shells are lost (the test pins this down). There is no
  protection beyond the checks before the exec (`state-formats` and the check
  run of the resume).
- An update between versions with different state formats without a restart:
  such a reload is currently refused (shells intact); there is no migration of
  state from the old format to the new one.
- Keys and mouse: encoding is checked by the screen's unit tests (including
  Ctrl on a Russian layout by the physical key `KeyInput.code`, Alt as `ESC`
  and the character produced, composed characters (AltGr, Option) as
  themselves, Dvorak and AZERTY, where the Latin character decides, and the
  base key in the kitty protocol); end-to-end use cases are itests UC-079.
- Scrolling while the pane is resized.
- tilr Cloud: automated tests play Cloud and `cloudflared`. A real
  `cloudflared` and a real Cloudflare tunnel have never been tested.
- A `cloudflared` left behind after the server crashed (SIGKILL) is not
  cleaned up by anyone.
- Files: the temporary file of a write cut short by a reload is removed by
  the new server as it starts (by its note in `writes/` of the runtime
  directory; a unit test in `files.rs`, end to end itests UC-064); the client
  sets up watches again after a reload, as it does subscriptions.
- Files and updates on disk: that a finished write and an installed release
  are synced (`fsync` of the file before the rename, of the directory after
  it, before the answer or `updated`) is not visible to these tests; itests
  UC-046 and UC-060 trace the system calls under `strace`. A power loss is not
  tested.
- Login shells and their startup files: which shell is started how (zsh
  through `ZDOTDIR`, bash `--posix` with `$ENV`, fish `--init-command`, others
  as before) and the wrappers in `<runtime dir>/shell/` are unit tests
  (`pty::tests::a_login_shell_is_wrapped_by_its_name`,
  `shell::tests::the_wrappers_are_written_private_and_replaced_whole`,
  `shell::tests::no_wrappers_means_shells_start_as_before`,
  `shell::tests::servers_starting_at_once_each_install_the_wrappers`); that the tools
  stay first on `PATH` with profiles that reset it, in real bash, zsh, fish
  and dash, is itests UC-07B.
- `tilr service install|uninstall`: `crates/tilr/tests` start no service
  manager. Unit tests in `crates/tilr/src/service.rs` check the unit, plist
  and crontab line, that a unit or plist without the `tilr service` mark is
  not replaced (`a_file_without_the_mark_is_not_replaced`) and that a missing
  crontab is recognized from cronie's and busybox's messages
  (`a_missing_crontab_is_recognized_from_cron_and_busybox`); end to end with
  stand-in `systemctl`, `loginctl` and `crontab`: itests UC-020…UC-023.
- `tilr edit` / `tilr open` and a host socket another user serves at
  `$TILR_SOCK` (exit 1, not a byte sent): it takes a second user, so it is
  itests UC-03A; the uid comparison is the unit test
  `local::tests::a_peer_of_another_uid_is_refused` in `tilr-proto`.
- `tilr` in a terminal: drawing is checked only by what shows in the pty
  (text, the prompt); colours, the mouse, pasting and layouts have not been
  run through a real terminal. Drawing assumes the pane is the size of the
  terminal (a second client of another size changes it).
- SSH agent: pane sockets left behind after the server crashed (SIGKILL) are
  not cleaned up by anyone. A real `ssh` with a real agent through the client
  has not been tested: the tests play both the program and the client.

## OSC 8 hyperlink frames

| Use case | Test |
|---|---|
| Links split runs, share a frame URI table across rows, and disappear from unlinked frames | tilr-screen: `ghostty::tests::a_hyperlink_goes_with_its_run` |
| Linked trailing spaces, including an all-space label, keep their cells | tilr-screen: `ghostty::tests::linked_trailing_spaces_keep_their_cells` |
| URIs longer than 8 KiB remain plain text (the VT engine may reject them earlier) | tilr-screen: `ghostty::tests::an_overlong_hyperlink_is_left_out` |
| Attach opens and closes OSC 8 around a linked run | tilr: `attach::tests::a_linked_run_is_drawn_inside_osc_8` |
| The VT engine retains a 2046-byte parameter-free URI and drops a 2047-byte URI without losing the label | tilr-screen: `ghostty::tests::the_vt_osc_limit_keeps_text_but_drops_long_links` |
| A URI read returning `OutOfSpace` leaves the frame URI table unchanged | tilr-screen: `ghostty::tests::an_out_of_space_uri_is_left_out` |
| A URI containing invalid UTF-8 leaves its text intact | tilr-screen: `ghostty::tests::a_non_utf8_hyperlink_is_plain_text` |

Shared Ghostty build tooling: `ghostty_script::shared_ghostty_build_reuses_complete_toolchain_prefixes`
checks pinned build flags, package relocation, reuse, Zig/SDK identity changes, Linux
SDK independence and explicit recovery after failure through deterministic tool fixtures.

## Coverage report regression tests

`itests/tests/test_coverage.py` checks requirement-local Python test evidence,
crate-qualified Cargo citations, rejection of unrelated paths, and local JSON/Markdown
generation with Git ignore rules. It also checks report selection and preservation of
the last recorded run. Run with `uv run --no-project python -m unittest discover -s
itests/tests -p test_coverage.py`.

- macOS CDN releases: `release::both_macos_architectures_publish_the_signed_bytes_and_checked_layout`
  publishes both macOS architectures and verifies signed archive members, checksums,
  latest pointers, upload order and upload-only without Apple credentials.
- macOS release failures: `release::macos_signing_and_notarization_failures_publish_nothing`
  rejects missing credentials, failed signing/verification and failed or rejected notarization.
- Native CDN update: `release::the_layout_release_sh_writes_is_what_tilrd_update_reads`
  updates a copied native daemon from the real release-script layout on Linux and macOS.
- Foreign macOS releases: `update::fetch_release_writes_a_checked_archive` checks both
  Apple architectures without executing their programs.

- Release-line version and changelog: `run.test.cjs` in the pinned
  `tilr-dev/.github` workflow uses the real engine and local Git fixtures for a second release branch, a fix-only first release,
  same-line patches, annotated stable tags, ignored RCs, shipped cherry-picks,
  bootstrap, divergent tags, PR creation and merged-PR publication outputs.
  Caller wiring is checked by `.github/release-workflow.test.cjs` and
  `release::releases_run_only_on_release_branches`.
- Beta CDN publication: `release::beta_publication_uploads_only_archives_checksums_and_selected_beta_pointers`
  checks candidate upload order and isolation from latest/install.sh, upload-only and checksum validation.
  `release::beta_publication_failure_does_not_advance_the_pointer_or_publish_the_installer` checks failed uploads.
- Beta updates: `update::update_selects_beta_without_changing_the_stable_default` installs a candidate
  from a local CDN and checks absent/empty server.toml, explicit stable and ignored channel environment variable.
  `update::update_rejects_invalid_channels_and_does_not_fall_back_from_beta` checks missing beta
  and invalid configuration failures before CDN access without installation changes.
  `update::update_rejects_the_removed_channel_flag_before_contacting_cdn` checks argument rejection.
  `update::configured_beta_stays_current_when_stable_is_older` checks an explicit config path
  keeps an up-to-date beta installation unchanged even when stable offers an older release.

## Release upstream gate

- `release::release_upstream_checks_real_git_histories`: direct and forged fixes fail;
  upstream commits and cherry-picks pass; mixed PRs, novel merges, empty commits and
  automation with novel patches fail; upstream-only automation passes.
- `release::release_upstream_workflow_is_trusted`: the release branch PR check executes main's
  checker with read-only permissions and fetches candidate Git objects as data.

- Signed update metadata: `update::update_requires_authentic_metadata_before_downloading`
  rejects missing, forged, malformed and mismatched manifests before requesting an archive,
  preserves both installed programs, and installs a release with an authentic manifest.
- `update::update_rejects_cross_channel_replay_before_downloading` rejects authentic
  metadata replayed from beta to stable or stable to beta without requesting an archive
  or changing either installed program.
- `release::manifest_signing_supports_keg_only_openssl_and_reports_unsupported_tools`
  signs with keg-only Homebrew OpenSSL on both macOS architectures and reports the
  selected binary and version when an explicit OpenSSL override cannot sign Ed25519.

Direct host screen erase (`crates/tilr-screen/tests/direct_erase.rs`) preserves
split CSI/OSC/DCS commands, rendition, origin mode, margins and paste mode,
homes absolutely, emits no PTY data and applies both history policies on primary
and alternate screens.

## The bus crate — `crates/tilr-bus`

The wire of `tilr.bus.v1`, its payload schemas and the Rust client, tested without a server:
the client tests drive a partner in the test that plays the broker (`tests/common/mod.rs`).

| Use case | Test |
|---|---|
| Every envelope kind survives framing for a WebSocket and for a stream socket | `codec::tests::every_envelope_kind_round_trips_on_both_transports` |
| An envelope under 256 bytes goes plain behind flag 0 | `codec::tests::small_envelopes_stay_plain` |
| A larger envelope is compressed with zstd behind flag 1 and comes back the same | `codec::tests::large_envelopes_are_compressed` |
| A chunk whose payload its producer compressed goes plain, the payload unchanged | `codec::tests::a_compressed_chunk_is_not_compressed_again` |
| An envelope that does not compress goes plain, one byte over its encoding | `codec::tests::an_envelope_that_does_not_compress_goes_plain` |
| An empty message, an unknown flag, bad zstd and bad protobuf are refused | `codec::tests::rejects_garbage` |
| A stream frame cut short waits for the rest; two frames in one read come apart | `codec::tests::a_truncated_stream_frame_waits_for_the_rest`, `codec::tests::two_stream_frames_in_one_read_come_apart` |
| An envelope over 16 MiB is refused both ways, a length prefix over it before its body, a zstd bomb at the limit | `codec::tests::a_frame_over_the_limit_is_refused` |
| An envelope of exactly 16 MiB passes | `codec::tests::a_frame_at_the_limit_passes` |
| Envelope variants and fields of a later version are ignored | `codec::tests::unknown_envelope_variants_are_ignored` |
| Methods and subjects are two or more segments of `[a-z0-9_-]` | `names::tests::methods_and_subjects_have_two_or_more_segments` |
| Patterns match as NATS subjects (`*` one segment, a trailing `>` one or more) | `names::tests::patterns_match_as_nats_subjects`, `names::tests::a_pattern_is_segments_stars_and_a_trailing_tail` |
| `bus`, `server`, `fs`, `exec` and `clipboard` are the core's namespaces; `pane` is the core's while `[namespaces]` names no holder | `names::tests::the_core_namespaces_are_reserved`, `methods::tests::every_core_method_is_a_valid_name_in_a_reserved_namespace_or_pane` |
| The bulk streams are `server.update`, `server.command`, `fs.read`, `exec.run` and `clipboard.get`; `pane.output` is interactive | `methods::tests::bulk_streams_are_the_ones_design_t3_names` |
| The core's event subjects are valid | `methods::tests::event_subjects_are_valid` |
| A `tilr.v1` `Frame` decodes as `tilr.pane.v1.Frame` and encodes back to the same bytes | `schema::a_tilr_v1_frame_decodes_as_a_pane_frame` |
| A `tilr.v1` `PaneList` decodes as the reply of `pane.list` | `schema::a_tilr_v1_pane_list_decodes_as_the_reply_of_pane_list` |
| A `tilr.v1` key message decodes as `pane.input` with its seq and input_seq | `schema::a_tilr_v1_key_message_decodes_as_pane_input` |
| The internal input fields of `tilr.v1` do not exist on the bus | `schema::the_internal_input_fields_of_tilr_v1_do_not_exist_on_the_bus` |
| The environment names the transport (fd, instance socket, WebSocket, the Unix socket); without one, connecting is `unavailable` naming the variables | `client::tests::the_environment_names_the_transport`, `client::tests::without_a_bus_in_the_environment_connecting_is_unavailable` |
| A credential is base64url as `tilr bus token` prints it and is never shown | `client::tests::a_credential_is_base64url_and_never_shown` |
| The bus descriptor must be an open socket: a file or a closed number is refused and left alone | `client::tests::the_bus_descriptor_must_be_an_open_socket` |
| The bus descriptor is taken once; a second take is refused | `client::tests::the_bus_descriptor_is_taken_once` |
| A transport's debug form never shows its tokens | `client::tests::a_transport_never_shows_its_tokens` |
| A zstd chunk is decompressed on reading | `client::tests::a_zstd_chunk_is_decompressed_on_reading` |
| Hello comes first with the version, name, client id and provided methods; the identity is the broker's | `client::hello_comes_first_and_the_identity_is_the_brokers_answer` |
| A refused Hello is an error with the broker's code | `client::a_refused_hello_is_an_error_with_the_brokers_code` |
| A server that accepts and says nothing times the handshake out | `client::a_server_that_accepts_and_says_nothing_times_out_the_handshake` |
| A Call read together with HelloAck is answered | `client::a_call_that_comes_with_hello_ack_is_answered` |
| A call carries target, timeout, content type, credential and trace id and is answered with its reply | `client::a_call_is_answered_with_its_reply` |
| A failed call says why with the code and message | `client::a_failed_call_says_why_with_the_code_and_message` |
| A typed call sends and reads protobuf; a reply that does not decode is `bad_reply` | `client::a_typed_call_sends_and_reads_protobuf` |
| A call that times out or is dropped is cancelled; a late reply is dropped | `client::a_call_that_is_given_up_is_cancelled` |
| The end of the connection fails pending calls `unavailable` | `client::the_end_of_the_connection_fails_pending_calls_unavailable` |
| A `ConnectionError` reaches pending calls with its code | `client::a_connection_error_reaches_pending_calls_with_its_code` |
| Calls beyond `max_in_flight` wait for a slot | `client::calls_wait_for_a_slot_beyond_max_in_flight` |
| A payload over the limit is refused as `too_large` without sending | `client::a_payload_over_the_limit_is_refused_without_sending` |
| A stream is read chunk by chunk, credit goes back as chunks are taken, `End` carries its payload | `client::a_stream_is_read_chunk_by_chunk_and_credit_goes_back` |
| A stream answered with an error ends with it | `client::a_stream_answered_with_an_error_ends_with_it` |
| A provider that overruns the credit ends the stream as `bad_reply` and is cancelled | `client::a_provider_that_overruns_the_credit_ends_the_stream_as_bad_reply` |
| Leaving a stream early cancels it | `client::leaving_a_stream_early_cancels_it` |
| A stream that ended with End or an error frees its `max_in_flight` slot while still held | `client::a_stream_that_ended_frees_its_slot` |
| A provided method answers and sees the caller, its time left and its credential | `client::a_provided_method_answers_and_sees_who_called` |
| A method not provided is answered `not_supported` | `client::a_method_not_provided_is_answered_not_supported` |
| A handler's error keeps its code; a panic is `handler_error` | `client::a_handlers_error_keeps_its_code_and_a_panic_is_a_handler_error` |
| A handler that panics before returning its future is `handler_error`, for a method and a stream | `client::a_handler_that_panics_before_its_future_is_a_handler_error` |
| A cancelled handler stops without a reply | `client::a_cancelled_handler_stops_without_a_reply` |
| A handler can close the connection after its reply, which goes out first | `client::a_handler_can_close_the_connection_after_its_reply` |
| A provided stream is paced by the reader's credit | `client::a_provided_stream_is_paced_by_the_readers_credit` |
| Events reach the subscriptions whose pattern matches; dropping one unsubscribes | `client::events_reach_the_subscriptions_whose_pattern_matches` |
| A denied subscription fails with `denied`; a bad pattern is `bad_request` | `client::a_denied_subscription_fails_with_denied` |
| A subscription that cannot be sent (`too_large`, a closed connection) leaves nothing pending | `client::tests::a_subscribe_that_cannot_be_sent_leaves_nothing_pending` |
| A full subscription keeps 1024 events and counts those it dropped | `client::a_full_subscription_counts_the_events_it_dropped` |
| Emitting, activating and renewing send their envelopes; a renewal from the broker replaces the token | `client::emitting_activating_and_renewing_send_their_envelopes` |
| The same call works over an instance socket and a WebSocket with subprotocol, access token, credential and origin | `client::the_same_call_works_over_fd_socket_and_websocket` |
| A bad WebSocket message is skipped; a close code (4000) is reported | `client::a_bad_websocket_message_is_skipped_and_a_close_code_is_reported` |
| Dropping the last handle closes the connection | `client::dropping_the_last_handle_closes_the_connection` |
| The test runtime connects over an instance socket with its token and provides its methods | `runtime::the_test_runtime_provides_its_methods_over_an_instance_socket` |
| The test runtime answers `test.close_bus`, then closes its connection and keeps running | `runtime::the_test_runtime_answers_close_bus_before_it_closes_the_connection` |
| The test runtime's flood waits for credit | `runtime::the_test_runtimes_flood_waits_for_credit` |
| The test runtime with `TEST_NO_HELLO` says nothing | `runtime::the_test_runtime_without_hello_says_nothing` |

## The bus broker — `tests/bus.rs`

`tilrd` serves `tilr.bus.v1` beside `tilr.v1`: a WebSocket handshake that offers the
subprotocol on the TCP port or the Unix socket is a bus participant. The broker sets
`from`, routes calls (round robin, last active), keeps the order between two
participants, relays streams and events, and is itself the participant `tilrd`
(`bus.ping`). Participants are the test runtime and `tilr_bus` clients as the owner, and
raw clients that write envelopes by hand (`tests/common/bus.rs`).

| Use case | Test |
|---|---|
| Hello comes first (a bad first message is `expected_hello` too) and names version 1; a wrong token or a credential is denied; tilr.v1 is served as before | `bus::hello_comes_first_and_names_a_version` |
| The first thing a participant hears is its HelloAck, nothing from before it | `bus::the_first_thing_a_participant_hears_is_its_hello_ack` |
| A participant is callable once it has its HelloAck: held just before the broker enters it (failpoint `bus-registering:<name>`), it has no HelloAck and is not logged greeted; once it has its HelloAck, a call of its method reaches it, not `not_found` | `bus::a_participant_is_callable_once_it_has_its_hello_ack` |
| The broker answers `bus.ping` in protobuf and in JSON | `bus::the_broker_answers_bus_ping` |
| A bad frame is reported and the connection stays; an unknown envelope or field is ignored | `bus::unknown_envelopes_are_ignored_and_bad_ones_reported` |
| `from` is always the caller's identity; a reply from another connection is dropped | `bus::from_is_always_the_callers_identity` |
| Calls go round robin over the providers; a method nobody provides is `not_found`, a target that is not connected `unavailable` | `bus::calls_go_round_robin_over_the_providers` |
| `LAST_ACTIVE` goes to the provider that activated last, then to the next | `bus::last_active_goes_to_the_provider_that_activated_last` |
| Methods in a reserved namespace cannot be provided, nor events emitted there | `bus::reserved_namespaces_cannot_be_provided` |
| A Hello that provides more than 1024 methods is refused `bad_request`; 1024 are accepted | `bus::a_hello_provides_at_most_1024_methods` |
| 1000 calls between two participants arrive in the order sent | `bus::calls_between_two_participants_keep_their_order` |
| A stream is a call answered in chunks and End; a cancel reaches the provider; a reply to a stream is `bad_reply` | `bus::a_stream_is_a_call_answered_in_chunks` |
| Events reach the subscribers connected now, by NATS patterns, once each, without history | `bus::events_reach_the_subscribers_connected_now` |
| A participant with the same client id supersedes the older (close 4000) | `bus::a_participant_with_the_same_client_id_supersedes_the_older` |
| The end of a relayed bulk stream, End or an error, comes after its chunks | `bus::the_end_of_a_relayed_bulk_stream_comes_after_its_chunks` |
| The end of a native bulk stream comes after its chunks | `supervisor::bus::broker::tests::the_end_of_a_bulk_stream_comes_after_its_chunks` |
| A late end of a cancelled native call leaves a new call of the same id alone | `supervisor::bus::broker::tests::a_late_end_of_a_cancelled_call_leaves_a_new_call_of_its_id_alone` |
| The stub authorizer allows the owner everything and an instance what its rights name | `supervisor::bus::authz::tests::the_stub_allows_what_the_rights_name` |
| The stub authorizer refuses every credential at Hello | `supervisor::bus::authz::tests::the_stub_refuses_every_credential_at_hello` |
| Event patterns match subjects as NATS does | `supervisor::bus::events::tests::patterns_match_as_nats_subjects` |
| An identity reads back from its text | `supervisor::bus::identity::tests::an_identity_reads_back_from_its_text` |

## The terminal on the bus — `tests/bus_terminal.rs`

The participant `tilrd` serves panes on `tilr.bus.v1` as on `tilr.v1`: `pane.*` calls
create, list, close, resize and type into panes, `pane.output` streams a pane's frames as
the pane process encoded them, `pane.read` reads it as text, and `pane.*` events with the
scope `pane:<id>` tell what changed. `tilr.v1` clients see the same panes meanwhile.
Helpers: `tests/common/bus_panes.rs`.

| Use case | Test |
|---|---|
| A pane is created, listed and closed by calls; `created_by` names the caller; a `tilr.v1` client sees it; a missing pane is `not_found` | `bus_terminal::a_pane_is_created_listed_and_closed_by_calls` |
| Pane changes are events in order (`pane.created`, `pane.title`, `pane.bell`, `pane.exited`, with `pane.changed`), scoped to the pane, from `tilrd` | `bus_terminal::pane_changes_are_events` |
| Watching a pane is a stream of frames: a full frame first, the stream's caller a viewer until it cancels, `End` with the exit when the program exits | `bus_terminal::watching_a_pane_is_a_stream_of_frames` |
| A watcher that reads nothing while its pane prints 7 MB gets the screen as it is then in a full frame and stays connected | `bus_terminal::a_lagging_watcher_skips_to_the_latest_screen` |
| Input is acknowledged once the pane applied it, also to a program that does not echo; 100 inputs arrive in order; the seq is echoed in a frame | `bus_terminal::input_is_acknowledged_after_it_is_applied` |
| Numbered input needs a stable client id, is applied once across reconnects, has counters per client id, and is refused after `pane.input_finalize` | `bus_terminal::numbered_input_is_applied_once_across_reconnects` |
| A pane reads as text with its cursor and history; a read with `since_seq` waits for a change (typing after its call is in) or the end of `wait_ms`, answered before a shorter deadline | `bus_terminal::reading_a_pane_and_waiting_for_a_change` |
| A pane is resized by a call, answered once applied: the list, the text and the program see the new size | `bus_terminal::a_pane_is_resized_by_a_call` |
| Keys, a paste and a mouse press reach the program as it reads them; a scroll moves the viewport into history and back | `bus_terminal::keys_mouse_paste_and_scroll_reach_the_pane` |
| A numbered input replayed while its bytes wait for the pty is written once, and both calls are answered after its last byte | `bus_terminal::a_replayed_input_still_pending_is_written_once` |
| Fields used towards pane processes cannot be sent in `pane.input`, nor `created_by` in `pane.create` | `bus_terminal::internal_fields_cannot_be_forged` |
| A read the pane process does not answer is `unavailable`; one waiting when the pane ends says it ended, with its exit code | `bus_terminal::a_read_the_pane_process_does_not_answer_ends` |
| A watcher behind when the pane exits gets the last screen before `End` | `bus_terminal::a_watcher_behind_when_the_pane_exits_gets_its_last_screen` |
| An input applied whose reply was lost with its connection is reported applied after reconnecting and not applied again | `bus_terminal::failpoints::an_input_whose_reply_was_lost_is_applied_once` |
| `pane.applied` closes a pane it sent numbered input to that does not answer within 5 s when the caller can close it | `bus_terminal::failpoints::a_stuck_pane_is_closed_by_pane_applied` |
| `pane.applied` leaves an unresponsive pane running when the credential lacks the close right and returns the other counters | `bus_terminal::failpoints::an_applied_probe_needs_close_authorization_to_kill_a_pane` |
| A reader of `pane.output` that stops reading holds up no other reader of its pane, no other pane and no input; reading again, it gets the screen as it is then | `bus_terminal::a_slow_reader_of_pane_output_holds_up_no_other_pane_or_reader` |
| A pane call past its deadline is answered `timeout` and its handler stopped: an input that is never applied, a `pane.output` whose caller is then no viewer | `bus_terminal::a_pane_call_past_its_deadline_is_answered_timeout_and_cancelled` |
| A finished foreground command is the event `pane.command_finished`, scoped to the pane, from `tilrd` | `bus_terminal::a_finished_command_is_a_pane_event` |
| A frame over a reader's window goes whole while it is short of credit: each image once, in image chunks no larger than the window, then the frame that places them | `bus_terminal::a_frame_over_the_window_goes_whole_to_a_reader_short_of_credit` |
| A pane the caller may not access is answered `not_found` `no such pane: <id>` by every pane call, as a missing pane is, and is not listed | `bus_terminal::failpoints::a_pane_the_caller_may_not_access_is_answered_as_a_missing_one` |
| Payloads pass byte for byte, whatever their content type | `bus::payloads_pass_byte_for_byte` |
| The core's methods answer JSON to JSON (proto3 JSON: lowerCamel names, 64-bit integers as strings) and protobuf to protobuf | `bus::core_methods_answer_json_to_json` |
| Unit: a frame goes on the bus as the pane encoded it, only its wrapping tag changed | `provider::serve::tests::a_frame_goes_on_the_bus_as_the_pane_encoded_it` |
| Unit: the full frame after a lag carries the consumer's latest skipped seq | `provider::serve::tests::a_frame_after_lag_carries_the_consumers_seq` |
| Unit: a frame over the largest chunk sends its images first | `provider::serve::tests::a_frame_over_max_frame_sends_its_images_first` |
| Unit: a frame is split to the stream's window, images first; a frame of text over it is `too_large` | `provider::serve::tests::a_frame_is_split_to_the_streams_window` |
| Unit: a full frame queued before a frame that did not fit the stream's queue is sent but does not end the lag; every delta sent follows the frame before it | `provider::serve::tests::a_full_frame_queued_before_a_missed_frame_does_not_end_the_lag` |
| Unit: a `pane.read` reply over `max_frame` as JSON (control characters escaped) is `too_large`, though it fits as protobuf | `provider::serve::tests::a_text_reply_over_max_frame_as_json_is_too_large` |
| Unit: a consumer's own seqs are told apart by connection | `provider::serve::tests::own_seqs_are_told_apart_by_connection` |
| Unit: numbered input identities differ by identity and client id | `provider::serve::tests::numbered_identities_differ_by_identity_and_client_id` |
| Unit: bytes in proto3 JSON are written padded and read in any base64 form | `json::tests::bytes_are_written_padded_and_read_in_any_base64_form` |
| Unit: the pane messages map to proto3 JSON and back | `json::tests::pane_messages_map_to_proto3_json_and_back` |
| Unit: the screen reads as text with its history, cursor and title (`crates/tilr-screen`) | `ghostty::tests::the_screen_reads_as_text_with_its_history` |
| Unit: the text of a screen is bounded: history past the bound left out, a viewport over it an error (`crates/tilr-screen`) | `ghostty::tests::the_text_of_a_screen_is_bounded` |
| The pane provider (`tilrd panes`, the built-in instance `panes` that `[namespaces] pane = "panes"` brings) serves a token's pane: created by it, `pane.created` from `instance:panes` scoped to the pane and owned by its creator, listed, read, watched, counted in `metrics.text`, `pane.exited` with its code | `bus_terminal::pane_provider::the_pane_provider_serves_the_panes_and_their_events` |
| Unit: the pane provider's pane environment (`TILR_PANES_ENV`) is NUL-separated `NAME=VALUE` and names the agent directory | `provider::tests::the_pane_environment_is_nul_separated_and_names_the_agent_directory` |
| Unit: the pane provider's `metrics.text` keeps the server's pane family names | `provider::metrics::tests::the_pane_families_keep_the_servers_names` |
| The built-in pane provider turned off (`[instances.panes] autostart = false`): tilrd starts, the instance is listed stopped, `pane.create` is `unavailable` "no provider of pane.create is connected", `server.info` answers on the same connection | `bus_terminal::without_a_pane_provider_pane_calls_are_refused` |
| Another participant named the holder of `pane` (`[namespaces] pane = "token:<name>"`) provides `pane.list` and gets its calls; tilrd provides no `pane.*`; no built-in instance | `bus_terminal::another_participant_provides_the_panes` |
| A server with default options: the built-in instance `panes` alone provides the pane methods (`pane.output` an interactive stream), tilrd none; a pane is created, watched with `pane.output` (its frames on the bus plain, `content_encoding` empty, though the pane process compressed them), typed into and read, `pane.created` and `pane.exited` scoped to the pane | `bus_terminal::the_pane_methods_are_provided_by_the_pane_provider` |
| Unit: `[namespaces] pane = "panes"` brings the built-in instance `panes` of the module `tilr-panes` with its rights; `[instances.panes]` may name no module; another holder leaves it out | `bus::config::tests::the_holder_panes_of_pane_is_the_built_in_pane_provider` |
| A copy made in a pane of the pane provider reaches the core by `clipboard.offer` (the holder of `pane` alone): `pane.copied` from `tilrd`, scoped to the pane and owned by its creator, the content read by the creator and a participant with `access:any`, and `not_found` to a participant with default own access | `bus_terminal::pane_provider::a_copy_in_a_pane_of_the_pane_provider_is_offered_to_the_core` |
| A copy the clipboard shims (`wl-copy`) make in a pane of the pane provider names only its pane: the core owns it by the pane's creator, read with `pane.list` (D7); `pane.copied` owned by the creator, who reads it with `clipboard.get` | `bus_terminal::pane_provider::a_copy_of_the_clipboard_shims_is_owned_by_the_panes_creator` |
| A copy the clipboard shims make before the server listed the new pane is kept, owned by the creator the pane provider lists; one naming a pane that does not exist is refused | `bus_terminal::failpoints::a_copy_made_before_the_core_heard_of_its_pane_is_kept` |
| Such copies asked about while the server's `pane.list` for them runs share the next one, on one connection, and none is refused for their number | `asks_of_creators_while_a_pane_list_runs_share_the_next_one` |
| A `tilr.v1` client's pane is the pane provider's, through the forwarding: created (the bus lists it, made by the owner), takes input, shows its output in frames, is resized and closed, with the provider's events pushed as `PaneList` and `PaneExited` | `bus_terminal::a_pane_of_tilr_v1_is_served_by_the_pane_provider` |
| A pane of the pane provider outlives the `tilr.v1` client that made it: after it disconnected, the next client lists the pane and sees its screen | `bus_terminal::pane_provider::a_pane_of_the_pane_provider_outlives_the_client_that_created_it` |

## The bus's bounds — `tests/bus.rs`

Why a call failed, deadlines and cancellation, credits per stream and per connection, the
two lanes, `busy` instead of growth, events dropped for a lagging subscriber
(`tilrd_bus_events_dropped_total`). Helpers in `tests/common/bus_streams.rs`.

| Use case | Test |
|---|---|
| A failed call says why: `not_found` for a method nobody provides (a name only a participant that is gone provided is forgotten), `unavailable` for a method of windows with none open, also on a fresh server, and once its providers are gone, `timeout` at the deadline (the callee gets `Cancel`), `bad_request` for a window over 16 MiB; a call that names no deadline gets 10 s | `bus::a_failed_call_says_why` |
| A connection superseded by the same client between its registration and its announcement stays ended: it is never announced up, nobody watching it is woken again | `supervisor::bus::broker::tests::a_connection_superseded_before_it_is_announced_is_never_up` |
| A provider that is draining gets no call: `unavailable` | `supervisor::bus::broker::tests::a_draining_provider_is_unavailable` |
| Draining a connection with a call it never answers ends at the timeout without spinning; the caller gets `unavailable`, the provider `Cancel` | `supervisor::bus::broker::tests::draining_a_connection_ends_at_its_deadline_without_spinning` |
| Draining the broker with a call never answered ends at the timeout without spinning; the caller gets `unavailable`, the provider `Cancel` | `supervisor::bus::broker::tests::the_broker_drain_ends_at_its_deadline_without_spinning` |
| tilrd's own call keeps the deadline it gives, over `call_timeout_ms`; without one it gets `call_timeout_ms` and the callee `Cancel` | `supervisor::bus::broker::tests::a_native_callers_own_deadline_is_kept` |
| The broker sends a connection a `CredentialUpdate` and tells when a connection ends | `supervisor::bus::broker::tests::the_broker_sends_a_credential_update_and_tells_when_a_connection_ends` |
| A call outside the caller's rights is `denied`, naming the method | `supervisor::bus::broker::tests::a_call_outside_its_rights_is_denied_naming_the_method` |
| 256 calls stay pending per caller and more are `busy`; a callee whose queue is full gets no more calls (`busy`) and is not closed | `bus::a_full_queue_is_answered_busy` |
| A nested call gets the time that is left; the callee is cancelled at the deadline and when the caller's connection ends | `bus::a_nested_call_gets_the_time_that_is_left_and_a_cancel` |
| A late `Reply`, `Chunk` or `End` after a timeout or a cancel is dropped | `bus::late_answers_after_a_timeout_or_a_cancel_are_dropped` |
| A native call past its deadline is answered `timeout` and its handler stopped | `supervisor::bus::broker::tests::a_native_call_past_its_deadline_is_answered_timeout_and_cancelled` |
| A lagging subscriber loses events, counted in the metric, not its connection | `bus::a_lagging_subscriber_loses_events_not_its_connection` |
| A participant that stops reading does not hold up calls between the others | `bus::a_slow_participant_does_not_hold_up_the_others` |
| A stream sends its reader's window, then waits for credit; the connection keeps answering | `bus::streams_are_paced_by_the_readers_credit` |
| A native stream sends no more than its credit; a chunk larger than its window ends it `too_large` | `supervisor::bus::broker::tests::a_native_stream_sends_no_more_than_its_credit` |
| The end of a native stream needs no credit | `supervisor::bus::broker::tests::the_end_of_a_native_stream_needs_no_credit` |
| A native bulk stream waits for the connection window, then goes on when credited | `supervisor::bus::broker::tests::a_native_bulk_stream_waits_for_the_connection_window` |
| A chunk larger than the window ends a latest-wins stream `too_large`; `try_send` is `Closed`, not `Full` | `supervisor::bus::broker::tests::a_chunk_larger_than_the_window_ends_a_latest_wins_stream` |
| A latest-wins producer waits for credit for its whole chunk, not a byte, and learns the window | `supervisor::bus::broker::tests::a_latest_wins_producer_waits_for_credit_for_its_chunk` |
| `caught_up` waits for a spent connection window: a latest-wins bulk producer does not spin | `supervisor::bus::broker::tests::caught_up_waits_for_the_connection_window` |
| A producer waiting in `caught_up` on a reader that does not read returns once the reader's connection ends, and its stream is closed | `supervisor::bus::broker::tests::a_producer_waiting_in_caught_up_returns_when_its_readers_connection_ends` |
| A provider that overruns a stream's credit is cancelled and its reader gets `bad_reply`, on either lane | `bus::a_stream_that_overruns_its_credit_is_ended` |
| An empty chunk is relayed like any other; empty chunks that pile up for a reader that does not read end their stream `bad_reply` (each counts as 1 KiB held), and the reader stays | `bus::an_empty_chunk_is_relayed_and_a_flood_of_tiny_ones_ends_the_stream` |
| A chunk the broker cannot relay within the frame limit ends its stream `too_large`, the provider is cancelled | `bus::a_chunk_too_large_to_relay_ends_its_stream` |
| Bulk data sent and not credited is at most 1 MiB per connection, across streams; interactive streams still flow | `bus::bulk_data_in_the_network_is_bounded_per_connection` |
| A bulk stream that ends uncredited gives the connection window back | `bus::a_bulk_stream_that_ends_uncredited_gives_the_window_back` |
| The end of a relayed bulk stream (End, an error, a timeout, its provider gone) waits behind the chunks the broker holds | `bus::the_end_of_a_relayed_bulk_stream_waits_behind_held_chunks` |
| A reader that never credits cannot grow what the broker holds of its streams: past 16 MiB a new stream is `busy` | `bus::a_reader_that_never_credits_cannot_grow_the_relay` |
| A reader that stops reading large interactive chunks is closed past 32 MiB queued, and sees code 4001 when it reads again before the close deadline | `bus::a_reader_that_stops_reading_large_interactive_chunks_is_closed_too_slow` |
| A reader that never reads large interactive chunks is closed past 32 MiB queued and sees its connection end without a close code once the 1 s close deadline passes | `bus::a_reader_that_never_reads_sees_its_too_slow_connection_end_without_a_code` |
| Interactive traffic goes ahead of bulk traffic: an echo is answered before the next megabyte of a bulk stream | `bus::interactive_traffic_goes_ahead_of_bulk_traffic` |

## Bus instances — `tests/bus.rs`

Components run as instances `tilrd` starts and supervises from its own `bus.toml`: a
process in a session of its own, its bus connection as descriptor 3 or on an instance
socket, restarted with a pause when it ends. Tests start the real server with a `bus.toml`
and the test runtime (`crates/tilr-bus/examples/test_runtime.rs`) as the module; the
`bus.*` control methods are called as the owner.

| Use case | Test |
|---|---|
| An instance of `bus.toml` is started, listed `up`, answers calls and is `instance:<name>`; `autostart = false` is listed `stopped` until `bus.start` | `bus::an_instance_from_bus_toml_is_started_and_answers` |
| No `bus.toml`: the built-in pane provider `panes` (module `tilr-panes`) is the only instance, up and providing the pane methods | `bus::the_built_in_pane_provider_runs_without_bus_toml` |
| A bad `bus.toml` at start (a misspelt key, the old `calls` key naming `rights`) is logged with the file, the server serves panes with no instances | `bus::a_bad_bus_toml_leaves_panes_working` |
| A bad `bus.toml` on `bus.reload_config` is `bad_config` and changes nothing: the instance keeps its pid | `bus::reloading_a_bad_bus_toml_changes_nothing` |
| A socket path over the platform limit is a configuration error, naming the file | `bus::a_socket_path_that_is_too_long_is_a_config_error` |
| `bus.toml` is read with its defaults; an unknown key, a wrong type, an instance without its module, an empty command, a reserved or unusable name are refused naming the reason | `supervisor::bus::config::tests::bus_toml_is_read_with_its_defaults` |
| A misspelt key is named, with its line | `supervisor::bus::config::tests::a_misspelt_key_is_named` |
| The first round's `calls` key says `rights` replaced it | `supervisor::bus::config::tests::the_first_rounds_calls_key_names_rights` |
| A wrong type is refused | `supervisor::bus::config::tests::a_wrong_type_is_refused` |
| A `drain_ms` over 30000 is refused | `supervisor::bus::config::tests::a_drain_over_the_limit_is_refused` |
| An instance needs a module and a module a command | `supervisor::bus::config::tests::an_instance_needs_a_module_and_a_module_a_command` |
| `owner`, `tilrd`, `bus…` and unusable instance names are refused | `supervisor::bus::config::tests::reserved_and_unusable_instance_names_are_refused` |
| A socket path over the platform limit is refused for a socket instance only | `supervisor::bus::config::tests::a_socket_path_over_the_platform_limit_is_refused` |
| A changed file is compared instance by instance: added, removed, changed, kept (`autostart` aside) | `supervisor::bus::config::tests::a_changed_file_is_compared_instance_by_instance` |
| A module's working directory defaults to the configuration directory | `supervisor::bus::config::tests::the_working_directory_defaults_to_the_configuration_directory` |
| An instance gets descriptor 3 as `TILR_BUS_FD`, its name and the configuration directory; its `env` over the module's over the server's, without pane variables; no other descriptor | `bus::an_instance_gets_its_connection_and_names` |
| A socket instance gets its socket (0600 in a 0700 directory) and a one-time token; the token is taken once, a second use or a wrong one is refused; a connection that says nothing is closed | `bus::a_socket_instance_connects_once_with_its_token` |
| A crashed instance is started again after 200, 400, 800 ms (as logged), counting `restarts` | `bus::a_crashed_instance_is_restarted_with_backoff` |
| An instance that closes its connection but keeps running is killed and started again | `bus::an_instance_that_loses_its_connection_is_restarted` |
| An instance that never says Hello is killed and started again (the limit is 30 s, shortened by the test build) | `bus::an_instance_that_never_says_hello_is_restarted` |
| A program that is not there is `spawn_failed`, one that exits before Hello `start_failed`; both are tried again | `bus::an_instance_that_cannot_start_is_reported` |
| `bus.stop` drains (a call in flight is answered), stops and keeps the instance stopped until `bus.start`; stopping or starting twice is no error | `bus::an_instance_is_stopped_and_started` |
| `bus.stop` ends an instance with SIGTERM: it starts with no signal blocked, though the supervisor's threads hold them | `bus::an_instance_is_stopped_with_sigterm` |
| An instance that ignores SIGTERM is killed after 3 s | `bus::an_instance_that_ignores_sigterm_is_killed_after_3_s` |
| A process an instance started ends with it, when the instance is stopped and when it exits by itself (its process group is killed before its leader is reaped) | `bus::an_instances_own_processes_end_with_it` |
| `bus.reload` of an instance that cannot start again answers `start_failed`; the instance stays supervised and comes up once it can | `bus::a_reload_answers_a_start_error` |
| `bus.reload` of a module or all takes the right over each instance it restarts (over every configured one for a module that does not exist): a caller without it is `denied` for a module that exists, one that does not and all alike, and nothing is restarted | `bus::reloading_a_module_takes_the_right_over_every_instance` |
| Every control check names one instance, with the call's credential: `bus.instances` and `bus.methods` check `list` on each configured instance, `bus.reload_config` each instance the file adds, changes or removes (every configured one for a bad file); one denial is `denied` and nothing is done (with Biscuit rights: an instance's own token narrowed to `s-*` by an appended block) | `bus::control_rights_are_checked_for_each_instance` |
| `bus.reload` of a module restarts its instances one at a time without a failed call; a caller that reloads itself has its reply first; the control right is checked | `bus::a_module_is_reloaded_one_instance_at_a_time` |
| `bus.reload_config` starts the added, stops the removed, reloads the changed and leaves the others and the manually stopped alone | `bus::reloading_bus_toml_applies_the_difference` |
| `bus.instances` lists instances and the outside participants, `bus.methods` the methods with their live providers; a draining instance is not offered | `bus::participants_and_methods_are_listed` |
| An instance's stdout and stderr lines are in the server log as `bus <name>: <line>`; a line over 64 KiB is cut | `bus::an_instances_output_is_in_the_server_log` |
| A line over the limit is cut and the next is whole | `supervisor::bus::runner::tests::an_instances_lines_are_cut_at_the_limit` |
| Instance states are named `down`, `starting`, `up`, `draining`, `stopped` | `supervisor::bus::runner::tests::states_are_named_as_listed` |
| The same call works over descriptor 3, an instance socket and a WebSocket | `bus::every_transport_speaks_the_same_envelopes` |
| A length prefix over 16 MiB closes an instance's connection and the instance is restarted | `bus::a_frame_over_the_limit_closes_the_connection` |
| An instance that provides a method of a reserved namespace is refused `reserved` and started again | `bus::reserved_namespaces_cannot_be_provided` |
| A reload keeps the instances that are up: same process, connection held across the exec and greeted again, subscriptions made again; one stopped by hand is started by the successor from `bus.toml` | `bus::an_instance_keeps_its_process_across_a_reload_of_the_server` |
| An instance that exits when told `reloading` is started again with backoff, and `restarts` counts it | `bus::an_instance_that_exits_on_reloading_is_restarted` |
| A reload whose exec fails leaves the server running with its instances, each greeted again on its connection | `bus::a_failed_reload_keeps_the_instances` |
| † An instance in the middle of writing an envelope as the server reloads (failpoint `bus-partial-read:<name>` holds the reader once part of it is read): what was read goes to the successor, which reads on from it; the instance is kept (same pid, no restart) | `bus::an_instance_writing_an_envelope_as_the_server_reloads_is_kept` |
| A reload of the server does not wait for an instance's drain: a `bus.stop` draining a long call ends at once; `drain_ms` over 30000 is `bad_request` | `bus::a_reload_of_the_server_does_not_wait_for_a_long_drain` |
| The control methods take and answer proto3 JSON | `bus::the_control_methods_answer_json` |
| `call_timeout_ms` of `bus.toml` bounds every call, read at start and applied on `bus.reload_config`: a call without a deadline gets it, a longer one is held to it, 0 is none and a call keeps a shorter one it names | `bus::call_timeout_ms_of_bus_toml_bounds_every_call` |
| A method a configured instance provided, or its `provide` rights name exactly, is `unavailable` while no provider is up (also before the instance first ran); a pattern names none, an unknown name is `not_found` | `bus::a_method_of_a_configured_instance_is_unavailable_while_it_is_down` |
| `bus.start` answers once the broker entered the instance (held just before, failpoint `bus-registering:t-1`, it has not answered and the instance is `starting`); when it answers, the instance's methods are callable, listed by `bus.methods` and known (`unavailable` once it is stopped) | `bus::a_started_instance_is_callable_and_listed_when_bus_start_returns` |
| A stopped instance is offered no new call by method before it is listed `draining`: held between the two (failpoint `bus-draining:t-1`), a call of its method is `unavailable` and `bus.methods` does not list it | `bus::a_draining_instance_is_offered_no_calls_before_it_is_listed_draining` |

## The core's services on the bus — `tests/bus_terminal.rs`, `tests/reload.rs`, `tests/update.rs`

Change `bus-core-services`: `server.*`, `fs.*`, `exec.*`, `clipboard.*` and `pane.copied`.

| Use case | Test |
|---|---|
| The built-in instance `panes` is the provider of the pane methods, `tilrd` of the service methods; the service streams are on the bulk lane | `bus_terminal::services::tilrd_provides_the_terminal_methods` |
| `server.info` says what `tilr.v1`'s HelloAck says, in protobuf and JSON; a feature turned off is not listed and its methods are `not_found`, server commands still run | `bus_terminal::services::server_info_describes_the_server` |
| Files are made, written in chunks (there only after the last), listed, looked at, renamed and deleted by calls; a watch emits `fs.changed.<id>` until `fs.unwatch`; a path outside the roots is refused with a message for the user; JSON for scripts | `bus_terminal::services::files_are_listed_changed_and_watched_on_the_bus` |
| `fs.read` streams a 4 MiB file whole, each chunk within a 256 KiB window, or a part of it; a failed read ends the stream with the error; a refused upload gets the error for that chunk and each later one, the file stays | `bus_terminal::services::file_content_moves_in_chunks` |
| `exec.run` streams `started`, stdout and stderr apart and the exit; `exec.input` answers what the program took; `exec.signal` signals it; another connection's program is `not_found`, a program that is not there `spawn_failed` | `bus_terminal::services::a_program_runs_on_the_bus_and_its_outputs_come_apart` |
| Cancelling an `exec.run` stream kills the program's whole group (a child holding a FIFO open goes too) | `bus_terminal::services::a_cancelled_program_ends_with_its_group` |
| The tests' held FIFO hears its last writer close, on macOS too (where kqueue does not report it) | `bus_terminal::services::fifo_held_hears_the_last_writer_close` |
| `server.command` runs the server's own executable for the owner on the Unix socket; on TCP, even with the access token, it is `denied` and nothing runs | `bus_terminal::services::server_commands_are_taken_on_the_unix_socket_only` |
| A copy made in a pane (OSC 52) is the event `pane.copied` with scope `pane:<id>`; `clipboard.get` streams it until a newer copy replaces it, then `not_found` | `bus_terminal::services::a_copy_in_a_pane_is_an_event_and_its_content_a_stream` |
| `clipboard.put` takes content in chunks that a pane's `xclip` reads once the last is answered; over `clipboard_max_bytes` the transfer is refused, every chunk of it | `bus_terminal::services::the_shared_clipboard_takes_an_upload_in_chunks` |
| `server.reload` is answered or its connection ends first, the connection ends with the exec, the server reloads and the pane keeps running with the same pid | `reload::a_reload_asked_on_the_bus_keeps_the_panes` |
| `server.update` streams the output of `tilrd update` and ends with its exit | `update::an_update_asked_on_the_bus_streams_its_progress` |
| An instance that may call `server.*` without a `control` right is `denied` `server.reload` and `server.update`, and `server.command` as not the owner; a method outside its `call` rights is `denied` before it runs | `bus_terminal::services::an_instance_without_the_rights_is_denied_the_server_methods` |
| An instance whose only `control` right is `server.update` runs `server.update` and is `denied` `server.reload`: each server method needs the action of its own name | `bus_terminal::services::each_server_method_needs_its_own_control_action` |
| A read-only server refuses `fs.write`, `fs.mkdir`, `fs.rename` and `fs.delete` on the bus, nothing changes, `fs.list` still answers | `bus_terminal::services::a_read_only_server_refuses_changes_on_the_bus` |
| A link out of the home directory, `..`, and a rename out of it or through such a link are refused as outside the shared directories | `bus_terminal::services::a_path_out_of_the_roots_is_refused_on_the_bus` |
| An upload over `fs_max_bytes`, or carrying more than its `total_size` across chunks, is refused; the file is not made and no temporary file is left | `bus_terminal::services::an_upload_is_held_to_its_size_and_the_servers_limit` |
| `fs.unwatch` of another connection's watch is `not_found`; its own connection still unwatches it | `bus_terminal::services::a_watch_is_unwatched_only_by_its_connection` |
| A connection has at most 16 uploads in progress and 32 watches: one more is `busy`, and is taken once one is gone | `bus_terminal::services::a_connection_has_at_most_16_uploads_and_32_watches` |
| An upload that failed before its last chunk is no longer in progress: it leaves room for another, and its later chunks get its failure | `bus_terminal::services::a_failed_upload_is_no_longer_in_progress` |
| A connection runs at most 64 programs: one more is `busy`; another connection has its own | `bus_terminal::services::a_connection_runs_at_most_64_programs` |
| A connection's watch, upload and program (its group) go when it closes or a connection of the same client supersedes it | `bus_terminal::services::what_a_connection_made_goes_when_it_ends_or_is_superseded` |
| A program writing 4 MiB to a reader with a 64 KiB window that takes nothing after `started` waits for the reader (logged) without finishing; taken, all of it comes | `bus_terminal::services::a_reader_that_credits_slowly_holds_the_program_back` |
| `exec.input` to another connection's program, or none, is `not_found`; more than 4 MiB not taken kills the program (`input overrun`) and is `bad_request` | `bus_terminal::services::exec_input_is_the_callers_and_overrun_kills_the_program` |
| A first `fs.write` chunk the server takes after its connection ended is refused and leaves no temporary file and no note (failpoint) | `bus_terminal::services::failpoints::a_first_chunk_taken_after_its_connection_ended_starts_no_upload` |
| A program whose stream is cancelled after it started, before the stream's handler took up its start, is killed with its group (failpoint) | `bus_terminal::services::failpoints::a_program_cancelled_as_it_starts_ends_with_its_group` |
| `clipboard.get` of a copy in a pane the caller may not access is `not_found` (failpoint) | `bus_terminal::services::failpoints::a_copy_of_a_pane_the_caller_may_not_access_is_not_found` |

## Rights on the bus — `tests/bus_acl.rs`

Biscuit tokens of the server (change `bus-rights`, design R1-R8): the owner mints them with
`bus.token` during each test, outside participants (`tilr_bus` clients and the test runtime,
`token:<name>`) use them; every key and token is made by the server under test. Instances
(`instance:<name>`, rights from `bus.toml`) are socket instances whose process hands its
socket token to the test, which then connects as the instance and holds the token the
server minted for it.

| Use case | Test |
|---|---|
| The root key is made once (0600) and kept across a restart; a token of the first start still verifies | `bus_acl::the_root_key_is_made_once` |
| The owner holds every right and has no token; a participant with a token is not the owner, also on the Unix socket | `bus_acl::the_owner_holds_every_right` |
| On TCP a participant needs the access token or a token of this server | `bus_acl::a_tcp_participant_needs_a_token` |
| A participant may call what its token lists and nothing else; `from` is its token's participant | `bus_acl::a_participant_may_do_what_its_token_lists` |
| A token without rights is allowed nothing but `bus.ping` | `bus_acl::a_token_without_rights_is_allowed_nothing` |
| Providing, emitting and subscribing need rights; a forged core event reaches nobody | `bus_acl::providing_emitting_and_subscribing_need_rights` |
| Control methods (`list`, per-instance actions, `token`, `revoke`, `rotate_key`, `server.reload`, `server.update`) need control rights; `call = ["*"]` reaches no control method; `reload:t-1` reloads t-1 and not t-2 or all, which keeps its pid; a narrow per-call credential on a wide connection is denied; a minter other than the owner mints only rights it holds | `bus_acl::control_methods_need_control_rights` |
| A `bus.*` method that is not known is a plain call: `not_found` to the owner and to `call = ["bus.*"]`, `denied` to a token without a right over it; look-alikes of `bus.token` (case, trailing dot or space, a Cyrillic letter) never reach it | `bus_acl::an_unknown_bus_method_is_not_found_to_whom_may_call_it` |
| With no instance configured, `bus.instances`, `bus.methods` and `bus.reload_config` need `list` or `reload_config` over every instance: a `call` right or rights over some instances are denied | `bus_acl::control_methods_need_their_right_with_no_instances` |
| An instance gets a token of its `bus.toml` rights in `HelloAck.credential` and may do what they list (calls, `reload` of one instance) and nothing else; one without rights may do nothing; callees see `from=instance:<name>` | `bus_acl::an_instance_may_do_what_its_rights_list` |
| An instance's token, handed out as text, is denied with `revoked` once the instance is stopped | `bus_acl::a_stopped_instances_token_is_revoked` |
| `server.command` is the owner's on the Unix socket only (not on TCP, not for any token); `server.update` needs its control action, not `call` | `bus_acl::server_command_is_the_owners_on_the_unix_socket_only` |
| A token minted by a participant is named under it (`token.<name>.…`), lives no longer than its token, is bound to its origin; revoked alone it leaves the minter working, the minter revoked ends it; an attenuated minter mints nothing | `bus_acl::a_minted_token_lives_within_its_minter` |
| The children of the instance `a` and the token `a` are `token:instance.a.x` and `token:token.a.x`; neither minter may name the other's or a name without its kind; revoking the token `a` ends its child only | `bus_acl::children_of_an_instance_and_a_token_of_one_name_differ` |
| A child's own name has no dot: the instance `a` is refused `instance.a.b.x` and mints `instance.a.x`; the instance `a.b` mints `instance.a.b.x` | `bus_acl::a_childs_own_name_has_no_dot` |
| † (macOS) Two instances that start at once both start: one whose fork falls between the moment the other's start makes its exec-report pipe and the moment that pipe is marked close-on-exec waits for its turn instead of keeping that pipe for good | `bus_acl::instances_starting_at_once_both_start` |
| The owner is refused the names `instance.a.x` and `token.a.x` (prefixes reserved for children) and mints `a.x` and `my-instance.x` | `bus_acl::the_owner_mints_no_name_of_a_childs_form` |
| A token of another server, or a malformed one, is denied at Hello and per call | `bus_acl::a_token_of_another_server_is_refused` |
| A per-call credential authorizes its call alone, for a narrow caller and against a wide one; `from` stays the caller; the audit names both | `bus_acl::a_per_call_credential_is_a_bearer` |
| `pane.*` is decided by `call` rights like every core method; a per-call credential decides it alone, the pane checks of `pane.create` and of a pane included | `bus_acl::pane_calls_follow_call_rights_and_a_per_call_credential` |
| An appended check sees the call in each pane check made for it: a token narrowed to `check if method("pane.list")` lists the panes and creates none; a per-call credential narrowed to `pane.create` creates a pane and cannot close it | `bus_acl::pane_checks_see_the_call_they_are_made_for` |
| Pane creation requires a named or wildcard profile right, or `unrestricted` when the request omits a profile. Supplying a command or working directory also requires `override` | `bus_acl::the_pane_provider_asks_for_the_callers_pane_rights` |
| The default access right filters `pane.list` by creator and gives `not_found` with the original name for direct operations on a foreign pane. The owner and `access:any` can access it | `bus_acl::pane_access_is_limited_to_the_creator_by_default` |
| A pane-scoped event reaches subscribers with `access:any` and the creator using default or explicit own access | `bus_acl::a_pane_event_reaches_only_who_may_access_the_pane` |
| `pane.create` with a profile is authorized before the profile is read: a token narrowed to `pane.list`, or one whose `PaneCreate` check refuses the profile, is `denied` without the file's error; that token creates a pane without a profile; the owner's call reads the file | `bus_acl::a_profile_is_read_only_after_pane_create_is_authorized` |
| An appended block narrows (one target); one that adds a fact is denied; over 8 blocks or 16 KiB is denied | `bus_acl::an_attenuated_token_only_narrows` |
| A block of facts and a 5-way join, or of a rule, is denied at once, per call and at Hello, also when its symbol names make it print as checks on `kind`; the token it came from still works | `bus_acl::authorization_that_runs_too_long_is_denied` |
| A revocation and a key rotation take effect inside the decision cache's second | `bus_acl::a_revocation_clears_cached_decisions` |
| A revoked token, and one attenuated from it, is denied at once and after a restart; its connection is closed with 4003 | `bus_acl::a_revoked_token_stops_working_at_once` |
| A key rotation ends every token at once and closes their connections with 4003; tokens of the new key work; a running instance gets a token of the new key by `CredentialUpdate` and keeps its connection and pid | `bus_acl::rotating_the_root_key_ends_every_token` |
| Denials, control calls, mints and revocations are audited without the token's bytes | `bus_acl::denied_and_control_calls_are_audited` |
| An instance's token is renewed 12 h after its start and sent to it by `CredentialUpdate`; the old one is revoked; its calls pass past the first token's expiry (test clock) | `bus_acl::an_instance_token_is_renewed` (failpoints) |
| An expired token is denied within a second of its expiry and its connection closed with 4003 (test clock) | `bus_acl::an_expired_token_is_refused` (failpoints) |
| An outside participant renews its token with `bus.renew` and `CredentialUpdate` and stays connected past the first expiry; one that does not is closed with 4003; an attenuated token is not renewed; another participant's token is not an update (test clock) | `bus_acl::an_outside_token_is_renewed_on_its_connection` (failpoints) |
| `bus.renew` is refused in the first half of a token's life, and for a token that already lives as long as its minter's (test clock) | `bus_acl::a_renewal_comes_in_the_second_half_and_stops_at_the_minters_expiry` (failpoints) |
| An appended block narrows a credential and keeps its signature; a fact in it grants nothing | `credential::tests::an_attenuated_credential_keeps_the_signature_and_only_narrows` |
| Attenuating refuses what is not a token or a block of Datalog | `credential::tests::attenuating_refuses_what_is_not_a_token_or_a_block` |
| The root key file is 0600 and reused; one open to others is refused, not replaced | `supervisor::bus::acl::tests::the_root_key_file_is_private_and_kept` |
| A root key open to others is refused whether it is read or made, naming the path and `chmod 600`; the key is not replaced | `supervisor::bus::acl::tests::a_root_key_open_to_others_is_refused` |
| A revocation file open to others is refused with the same message and makes the server refuse every token | `supervisor::bus::acl::tests::a_revocation_file_open_to_others_is_refused_and_refuses_every_token` |
| Each right allows its requests only; the reason names the missing right | `supervisor::bus::acl::tests::each_right_allows_its_requests_only` |
| `<action>:*` is the unscoped `<action>` (`list:*` lists, `*:*` is `*`); a prefix stays some instances | `supervisor::bus::acl::tests::an_action_over_every_instance_is_the_unscoped_right` |
| The root key's hex reads into wiped memory and gives the key the server holds | `supervisor::bus::acl::tests::the_root_key_reads_from_its_hex` |
| `*` rights, reserved namespaces, a principal without a token and the owner | `supervisor::bus::acl::tests::stars_and_the_owner` |
| A per-call credential decides alone and only for calls | `supervisor::bus::acl::tests::a_per_call_credential_decides_alone` |
| Appended blocks narrow and never widen; block, size and run limits; another key | `supervisor::bus::acl::tests::appended_blocks_narrow_and_never_widen` |
| An appended block holds bounded checks on the request's facts only: facts, rules, joins over the rights, closures, regexes and too many checks are refused before Datalog runs | `supervisor::bus::acl::tests::an_appended_block_holds_bounded_checks_only` |
| An appended block is read from its signed bytes, not its printed source: names that carry source text (comments, quotes, newlines, a trailing space) cannot hide facts, a rule or a join, a `trusting` scope is refused, and the largest accepted blocks decide in milliseconds | `supervisor::bus::acl::tests::an_appended_block_is_read_from_its_data_not_its_printed_text` |
| An appended block that is not its own canonical encoding (a required field left out, an unknown field of the same size in its place) is refused | `supervisor::bus::acl::tests::an_appended_block_that_is_not_its_own_encoding_is_refused` |
| Only the exact names are control methods; any other `bus.*` name is authorized as a call by the owner and `call` rights over it | `supervisor::bus::acl::tests::only_exact_names_are_control_methods` |
| Control and pane checks made for a call carry its `method`, `namespace` and `target` (one fact each), and a cached decision for one call is not reused for another | `supervisor::bus::acl::tests::follow_up_checks_carry_the_facts_of_their_call` |
| A token is bound to its server id, also with a copied key, also at Hello, a credential update and `bus.renew` | `supervisor::bus::acl::tests::a_token_is_bound_to_its_server_id` |
| Expiry, revocation (also through the cache and after a restart) and rotation | `supervisor::bus::acl::tests::expiry_revocation_and_rotation` |
| An instance gets a token of its rights at Hello; per call by others it is denied when no broker can say its connection lives; revoked at its end; never in Hello | `supervisor::bus::acl::tests::an_instance_gets_a_token_of_its_rights_at_hello` |
| Hello with a credential is its participant; origin binding; a credential update names the same participant | `supervisor::bus::acl::tests::hello_with_a_credential_is_its_participant` |
| `bus.token` checks the rights it is given and what a non-owner minter holds | `supervisor::bus::acl::tests::minting_checks_rights` |
| The revocation file reads back; a broken one refuses every token | `supervisor::bus::acl::tests::the_revocation_file_reads_back_and_a_broken_one_refuses_all` |
| A per-call credential decides the per-instance control checks of its call, not the connection's token | `supervisor::bus::acl::tests::a_bearer_decides_the_control_checks_of_its_call` |
| `server.command` is the owner's on the Unix socket only, for no token | `supervisor::bus::acl::tests::server_command_is_the_owners_on_the_unix_socket_only` |
| `server.update` needs the control action `server.update` | `supervisor::bus::acl::tests::server_update_needs_its_control_action` |
| Without an access token (`--no-auth`) a TCP connection without a credential is the owner, still without `server.command`; one with a credential is its participant | `supervisor::bus::acl::tests::without_an_access_token_tcp_is_the_owner` |
| A non-owner minter mints under its name and origin, never past its own token, never when attenuated; the chain of minters is kept | `supervisor::bus::acl::tests::a_minter_mints_under_its_name_origin_and_life` |
| A minted token dies with its minter and can be revoked alone, also after a restart | `supervisor::bus::acl::tests::a_child_dies_with_its_minter_and_alone` |
| A token renewed by whoever holds it dies when the owner revokes the one it gave out (the token or its id), also after a restart; the old tokens are refused once renewed, the reply names the first id | `supervisor::bus::acl::tests::a_renewal_dies_with_the_token_it_renewed` |
| Renewing a minter (`bus.renew`, an instance's 12 h renewal) keeps what it minted; revoking it, or an instance's end, ends them | `supervisor::bus::acl::tests::renewing_a_minter_keeps_its_children` |
| `bus.renew` in the second half of a token's life only, never past its minter's expiry | `supervisor::bus::acl::tests::renewal_is_for_the_second_half_and_stops_at_the_minters_expiry` |
| A valid instance request remains authorized after a pause during Datalog evaluation | `supervisor::bus::acl::tests::descheduling_does_not_deny_a_valid_request` |
| The decision is bounded by 1000 facts, 100 iterations and 1000 steps. Checks that exhaust the step budget produce `authorization limit reached` | `supervisor::bus::acl::tests::token_checks_exceeding_the_step_budget_are_denied` |
| Concurrent revocations all reach the file and survive a restart; no staged file is left | `supervisor::bus::acl::tests::concurrent_revocations_all_survive_a_restart` |
| A revocation file that does not read is never overwritten, by a revocation or a rotation; a restart still refuses | `supervisor::bus::acl::tests::a_broken_revocation_file_is_never_overwritten` |
| A call whose target is longer than any participant's name is denied unread and not cached; cache keys are length-prefixed hashes | `supervisor::bus::acl::tests::a_target_longer_than_a_name_is_denied_unread` |
| A revocation drops the cached decisions of the tokens it ends only | `supervisor::bus::acl::tests::a_revocation_keeps_the_decisions_of_other_tokens` |
| A block a holder signed with a P-256 key has both forms of its ECDSA signature as revocation ids; the other form verifies too | `supervisor::bus::acl::tests::an_ecdsa_block_has_both_forms_of_its_revocation_id` |
| Revoking a token whose last block is ECDSA-signed keeps both forms of its id and refuses the token in either form; the token it was attenuated from still works | `supervisor::bus::acl::tests::revoking_an_ecdsa_block_refuses_either_form_of_its_signature` |
| An Ed25519-only token has one revocation id per block; revoking an attenuated one ends it and what is attenuated from it only | `supervisor::bus::acl::tests::an_ed25519_token_has_one_revocation_id_per_block` |
| `bus.revoke` (and the other file methods) do nothing on the envelope path; the reply comes once it is revoked in memory and on disk | `supervisor::bus::acl::tests::the_file_methods_run_off_the_envelope_path` |
| The sweeper closes an outside participant, and renews an instance, whose token is of an earlier key | `supervisor::bus::acl::tests::the_sweeper_ends_tokens_of_an_earlier_key` |
| A request from an instance's own connection marks its seat open | `supervisor::bus::acl::tests::an_instance_acting_on_its_connection_is_seen` |
| `mint` never makes a token `verify` refuses (over 16 KiB, too many rights) | `supervisor::bus::acl::tests::mint_never_makes_a_token_verify_refuses` |

## Tilr Web on the bus — `tests/bus_web.rs`

| Use case | Test |
|---|---|
| A page uses its token to call a method, open a stream, subscribe to events and provide a method to another participant | `bus_web::a_page_calls_subscribes_and_provides` |
| The WebSocket handshake accepts an allowed origin or no origin and rejects a disallowed origin with HTTP 403 | `bus_web::only_allowed_origins_connect` |
| An origin-bound token works from the matching page and is denied from another allowed origin or with no origin | `bus_web::a_token_bound_to_an_origin_works_only_there` |
| Closing the providing window makes an in-flight call and subsequent calls to its method return `unavailable` | `bus_web::a_closed_window_makes_its_methods_unavailable` |
| Two windows receive the same event, while `LAST_ACTIVE` routes a call to one window and falls back to the other when it closes | `bus_web::two_windows_one_provider` |
| A page renews with `bus.renew`, sends `CredentialUpdate` on the open connection and finds its own pane after reconnecting with the renewed token | `bus_web::a_page_keeps_its_identity_and_renews_its_token` (failpoints) |

## Launch profiles (`pane-profiles`) - `tests/profiles.rs`, `crates/tilr-panes/src/profile.rs`, `crates/tilr-panes/src/provider/serve.rs`

| Use case | Test |
|---|---|
| A profile is the file `<name>.toml` in the configuration directory's `profiles/`; a pane created with it reports its name and command in the reply, in the `pane.created` event and in `pane.list`, a pane without one names none; tilrd provides `pane.profiles` | `profiles::a_pane_starts_with_the_profile_from_the_config_directory` |
| `profiles_dir` in `server.toml` names another directory, and the default one is not read | `profiles::profiles_dir_names_another_directory` |
| A server given `--config` elsewhere: the pane provider reads that file's `profiles_dir` (`pane.profiles`, `pane.create {profile}`), also after a reload | `profiles::the_pane_provider_reads_the_configuration_file_the_server_was_given` |
| `profiles_dir` defaults to `profiles/` next to the configuration file in use, must be absolute or `~`, and is the key's value otherwise | `config::tests::profiles_dir_defaults_next_to_the_configuration_file` |
| The default profiles directory next to a relative configuration file is made absolute | `config::tests::a_relative_configuration_file_gives_an_absolute_profiles_dir` |
| A profile file or directory that group or others can write, or that another user owns, does not load, and the error names the file; root may own them | `profiles::a_profile_others_can_write_is_refused`, `profile::tests::a_profile_others_can_write_does_not_load`, `profile::tests::only_the_user_or_root_may_own_a_profile_or_a_directory_above_it` |
| A symlinked profile is judged where it really is and must be a regular file; a group-writable directory of its target is refused | `profiles::a_symlinked_profile_in_a_group_writable_directory_is_refused`, `profile::tests::a_symlinked_profile_is_judged_where_it_lives` |
| Every directory above the profiles directory is checked up to `/` or the home directory (the home itself included), as sshd does | `profiles::a_group_writable_directory_above_the_profiles_is_refused`, `profile::tests::the_directories_above_are_checked_up_to_the_home_directory` |
| A profile larger than 64 KiB is refused, naming the file | `profiles::a_profile_larger_than_the_bound_is_refused`, `profile::tests::a_profile_is_read_up_to_its_bound` |
| A FIFO in place of a profile is refused at once, without waiting for a writer | `profiles::a_fifo_in_place_of_a_profile_is_refused_without_hanging` |
| A profile name is never a path: traversal, absolute and hidden names are refused before any file is read | `profiles::a_profile_name_is_never_a_path`, `profile::tests::names_never_are_paths`, `provider::serve::tests::a_bad_name_is_refused_before_any_file_is_touched` |
| An unknown profile or a missing directory is `no such profile` and the connection stays open; a profiles directory that cannot be read is an error of `pane.profiles`, not an empty listing | `profiles::an_unknown_profile_is_an_error`, `profile::tests::a_missing_profile_or_directory_is_no_such_profile` |
| A misspelt key makes the profile invalid; the error names the file and the key; strict TOML for every `[sandbox]` key | `profiles::a_misspelt_key_makes_the_profile_invalid`, `profile::tests::every_sandbox_key_is_parsed`, `provider::serve::tests::an_unknown_or_invalid_profile_is_bad_request_with_its_file` |
| Paths in a profile are absolute or `~`; relative ones are refused; `~` is the home directory; `.` and `..` fold | `profile::tests::relative_paths_are_refused`, `profile::tests::tilde_is_the_home_directory` |
| `[env]` and `[sandbox] env` names cannot be empty, contain `=`, or start with `TILR_` | `profile::tests::tilr_variables_cannot_be_set` |
| The request's command and an existing directory win over the profile's, the profile's `[env]` stays and `TERM` is the server's | `profiles::request_fields_override_the_profile`, `provider::serve::tests::the_request_wins_and_the_profiles_environment_stays` |
| Without a directory of its own a profile pane starts in the home directory, with the login shell | `provider::serve::tests::a_profile_without_a_directory_falls_back_to_home` |
| A request that names no profile is left to `pane.create` | `provider::serve::tests::no_profile_is_left_to_pane_create` |
| A profile is read on every create: an edit applies to the next pane only | `profiles::an_edited_profile_applies_to_the_next_pane_only` |
| A profile with `[sandbox]` is refused where the server cannot enforce it, and its program never starts; the start path itself refuses a sandbox it does not apply | `profiles::a_sandboxed_profile_is_refused_where_it_cannot_be_enforced`, `provider::serve::tests::prepare_create_refuses_a_sandbox_it_cannot_enforce`, `provider::serve::tests::the_start_path_refuses_a_sandbox_it_does_not_apply` |
| `pane.profiles` lists the profiles sorted by name with their errors, skips other files, cuts long texts, answers in protobuf and JSON; `sandboxed` is said of an invalid profile with a `[sandbox]` table too | `profiles::profiles_are_listed_with_their_errors`, `profile::tests::the_listing_is_sorted_with_errors_and_skips_other_files`, `profile::tests::only_a_sandbox_table_counts_as_a_sandbox` |

## The bus SDKs — `sdk/deno`, `sdk/python`

The Deno (and browser) library and the Python library, each against a real tilrd in
temporary directories, its own test runtime and, for a broker that a real server cannot be
made to act as (one that misbehaves, or holds a reply back), a fake broker; the Python tests also run the Deno runtime. Run by
`scripts/sdk-check.sh` (CI's job `sdk`).

| Use case | Test |
|---|---|
| The libraries connect over an inherited descriptor and an instance socket (fake brokers), a WebSocket with a credential (a fake broker) and as the owner over tilrd's Unix socket and its TCP port with the access token; a wrong token is denied; arguments beat the environment, in which `TILR_BUS_FD` beats `TILR_BUS_SOCK` beats `TILR_BUS_URL`; with nothing set, `unavailable` names the variables; a failed connect leaves the Bus to connect again | `sdk/deno/test/bus_test.ts::connects_over_fd_socket_and_websocket`, `sdk/python/tests/test_bus.py::test_connects_over_fd_socket_and_websocket` |
| Instances of `bus.toml` (descriptor and instance socket, started with `bus.start`) and a token participant over WebSocket answer `whoami` with their identities | `sdk/deno/test/bus_test.ts::instances_and_a_token_participant_connect_over_fd_socket_and_websocket`, `sdk/python/tests/test_bus.py::test_instances_and_a_token_participant_connect_over_fd_socket_and_websocket` |
| Calls and replies carry bytes and content type unchanged, compressed or not; a 64-bit nonce past 2^53 comes back from `bus.ping` with every bit | `sdk/deno/test/bus_test.ts::bytes_pass_unchanged`, `sdk/python/tests/test_bus.py::test_bytes_pass_unchanged` |
| A thrown `BusError` keeps its code, another error is `handler_error` without a traceback, the broker's errors come with its code (`not_found` for a method nobody provides or knows), a call for a method not provided is `not_supported` | `sdk/deno/test/bus_test.ts::errors_keep_their_codes`, `sdk/python/tests/test_bus.py::test_errors_keep_their_codes` |
| A handler awaiting a nested call holds up no other call; a chain back into the same participant completes, also from Python to Deno and back | `sdk/deno/test/bus_test.ts::nested_and_crossing_calls_complete`, `sdk/python/tests/test_bus.py::test_nested_and_crossing_calls_complete`, `sdk/python/tests/test_bus.py::test_python_calls_deno_and_back` |
| Events are emitted and received with subject, payload and `from`; unsubscribing stops them; a denied subscription is `denied` | `sdk/deno/test/bus_test.ts::events_are_emitted_and_received`, `sdk/python/tests/test_bus.py::test_events_are_emitted_and_received` |
| A subscription whose handler is behind holds 1024 events and drops the rest, counted in `dropped`; it and the connection stay and the events held arrive in order (fake broker) | `sdk/deno/test/bus_test.ts::a_subscriber_that_is_behind_drops_events`, `sdk/python/tests/test_bus.py::test_a_subscriber_that_is_behind_drops_events` |
| A reader that takes one chunk and stops holds the provider to its window: `test.flood` waits for credit having sent no more than the window beyond its credit; then the reader gets 64 MiB in order and the provider was never more than the window ahead (Deno's provider, and Python's for Python); leaving the loop (Deno) or `async with` (Python) early cancels the stream; a provided stream is paced by the reader's credit | `sdk/deno/test/bus_test.ts::streams_are_read_and_served_with_credit`, `sdk/python/tests/test_bus.py::test_streams_are_read_and_served_with_credit` |
| Leaving `async with bus.stream(...)` cancels at once, the stream still held: the broker gets the `Cancel`, then the next call in the freed slot (fake broker, `max_in_flight` 1) | `sdk/python/tests/test_bus.py::test_leaving_async_with_cancels_the_stream` |
| A script with a minted token (pane calls, `pane.exited`, `pane = ["profile:demo", "access:own"]`) over WebSocket creates a pane of a profile, types a line, reads it back and hears `pane.exited` | `sdk/deno/test/bus_test.ts::a_script_drives_a_terminal`, `sdk/python/tests/test_bus.py::test_a_script_drives_a_terminal` |
| The pane helpers send and decode `tilr.pane.v1` (create, typed line, read, events; fake broker); a 64-bit `seq` keeps every bit | `sdk/deno/test/bus_test.ts::pane_helpers_speak_the_pane_schema`, `sdk/python/tests/test_bus.py::test_pane_helpers_speak_the_pane_schema` |
| A caller's timeout cancels the handler; a handler sees its deadline; `ctx.call` passes the time left and the trace id on | `sdk/deno/test/bus_test.ts::a_cancel_aborts_the_handler`, `sdk/python/tests/test_bus.py::test_a_cancel_aborts_the_handler` |
| A call the broker cancelled gets no reply, whether its handler stops or answers anyway: the next envelope out is a later call's reply (fake broker) | `sdk/deno/test/bus_test.ts::a_cancelled_call_gets_no_reply`, `sdk/python/tests/test_bus.py::test_a_cancelled_call_gets_no_reply` |
| 1000 calls at once to tilrd, which answers `busy` past 256 pending, all complete within `max_in_flight`; a fake broker's `max_in_flight` 3 holds the fourth call back; a call over `max_frame` is `too_large` unsent and the connection stays | `sdk/deno/test/bus_test.ts::limits_are_respected`, `sdk/python/tests/test_bus.py::test_limits_are_respected` |
| Writes that wait for a stream socket to drain share one wait: no `close` or `drain` listener is left per write | `sdk/deno/test/bus_test.ts::backpressured_writes_add_no_listeners` |
| A closed connection fails every pending call and stream `unavailable` and completes the closed signal; the latest `CredentialUpdate` is the credential; a `ConnectionError` and then the close keep both the error and the close code | `sdk/deno/test/bus_test.ts::a_closed_connection_ends_pending_calls`, `sdk/python/tests/test_bus.py::test_a_closed_connection_ends_pending_calls` |

## Sandboxed panes on Linux (`sandbox-linux`) - `crates/tilr-panes/src/sandbox/`

The sandbox below the bus: `crates/tilr-panes/src/sandbox/tests.rs` makes the restriction of a pane and,
on Linux, starts real programs under it on a pty (`pty::spawn_with`, as the pane process
does) and checks what they can and cannot do. Landlock ABI 4 or later is required. Over
the bus, `tests/sandbox.rs` creates panes from sandboxed profiles on a real server and
reads what their programs did from a FIFO in a granted directory (helpers:
`tests/common/bus_sandbox.rs`); its tests but the feature check run on Linux only.

| Use case | Test |
|---|---|
| A grant over the state, runtime or configuration directory, inside one, or through `..` or a link to one, is refused naming it | `sandbox::tests::a_grant_covering_a_server_directory_is_refused` |
| A sandboxed pane's environment is made from scratch: the base variables, `TMPDIR`, `PATH`, the passed names, then `[env]`; never `TILR_*` or `SSH_AUTH_SOCK`, from the server or from `[env]` | `sandbox::tests::a_sandboxed_pane_gets_only_its_variables` |
| The server's executable is protected from `read_write` grants (not `read_only`); a `--config` file's directory and a profiles directory elsewhere are protected too | `sandbox::tests::the_servers_executable_and_configuration_are_protected` |
| A grant of `/dev/pts` (or a path over or in it) is warned about, naming the pane | `sandbox::tests::a_grant_of_the_users_terminals_is_warned_about` |
| A pane's private directory is 0700; it is removed when the pane ends, and those of panes that no longer run at start | `sandbox::tests::a_sandboxed_panes_directory_is_private_and_removed` |
| The request reaches the pane process whole in a 0600 file its command line names, with no `[env]` value on the command line; the file goes with the pane | `sandbox::tests::a_request_reaches_the_pane_process_in_a_private_file` |
| A kernel without signal scoping is named in a warning with the pane | `sandbox::tests::a_kernel_without_signal_scoping_is_named_in_a_warning` |
| Each network mode has a seccomp filter, for x86_64 and aarch64, whose jumps stay inside it and whose every path returns | `sandbox::linux::tests::every_network_mode_has_a_filter_that_assembles` |
| The filter of each architecture answers each refused syscall as the sandbox says (another ABI, x32, io_uring, namespaces, keyrings, sockets, netlink, `listen`) | `sandbox::linux::tests::the_filter_refuses_what_the_sandbox_does_not_allow` |
| The filter's syscall numbers are the host's | `sandbox::linux::tests::the_filters_syscall_numbers_are_the_hosts` |
| A sandboxed program writes only under `read_write`, reads `read_only`, neither reads nor lists elsewhere | `sandbox::tests::linux::a_sandboxed_program_writes_only_where_it_may` |
| A grandchild of the sandboxed program is restricted too | `sandbox::tests::linux::a_child_of_the_sandboxed_program_is_restricted_too` |
| Only granted programs run: a program of the user's elsewhere is refused, an `executables` path or name (looked up in `PATH`) runs | `sandbox::tests::linux::only_granted_programs_run_in_a_sandbox` |
| A script and a binary made in a `read_write` directory run there | `sandbox::tests::linux::a_script_and_a_binary_made_inside_run_inside` |
| `none` opens no socket, `client` connects out and cannot listen (UDP free, SCTP refused), `server` accepts | `sandbox::tests::linux::network_follows_the_request` |
| No Unix-domain socket (a stream `socketpair` works), no state file, and a grant over the server's directories starts nothing | `sandbox::tests::linux::a_sandboxed_program_cannot_reach_the_server` |
| A sandboxed program sees only its variables | `sandbox::tests::linux::a_sandboxed_program_has_only_its_variables` |
| A sandboxed pane opens its own terminal and `/dev/tty`, not another terminal of the user | `sandbox::tests::linux::a_sandboxed_pane_cannot_open_another_terminal` |
| With `/dev/pts` granted a terminal made inside works, and another terminal of the user opens too (the documented risk) | `sandbox::tests::linux::a_profile_granting_dev_pts_can_make_terminals` |
| `socketpair` makes no Unix datagram socket (on ABI 4 too), only connected streams and sequenced packets; nothing reaches a named or abstract datagram socket | `sandbox::tests::linux::a_unix_datagram_socket_cannot_be_made_with_socketpair` |
| Netlink opens only as `NETLINK_ROUTE`; `getaddrinfo` with `AI_ADDRCONFIG` works | `sandbox::tests::linux::only_routing_netlink_opens_in_a_sandbox` |
| No user or other namespace (`unshare`, `clone`: `EPERM`; `clone3`: `ENOSYS`); fork, threads and `subprocess` work | `sandbox::tests::linux::no_namespace_can_be_made_in_a_sandbox` |
| io_uring (`EACCES`), the keyrings, `bpf`, `perf_event_open`, `userfaultfd` and `setns` (`EPERM`) are refused | `sandbox::tests::linux::kernel_interfaces_a_pane_does_not_need_are_refused` |
| A descriptor of the pane process without close-on-exec does not reach the program | `sandbox::tests::linux::no_descriptor_of_the_pane_process_reaches_the_program` |
| A grant that became a link to a server directory (or a `read_write` one to the server's executable) is refused by what is opened for it | `sandbox::tests::linux::a_grant_that_became_a_link_to_a_server_directory_is_refused` |
| Metadata outside the grants can be changed (the token's mode, a file's times), contents not read (a limit) | `sandbox::tests::linux::metadata_outside_the_grants_can_be_changed` |
| A directory not granted cannot be listed, but an inotify watch on it learns the names made there (a limit) | `sandbox::tests::linux::names_in_a_directory_not_granted_can_be_watched` |
| A readable program runs from memory too: readable implies runnable (a limit) | `sandbox::tests::linux::a_readable_program_runs_from_memory_too` |
| A terminal made inside a sandbox opens its master, not its slave (a limit) | `sandbox::tests::linux::a_terminal_made_inside_a_sandbox_cannot_be_opened` |
| The private `TMPDIR` is writable | `sandbox::tests::linux::the_private_tmpdir_is_writable` |
| A restriction that cannot be installed runs nothing and leaves no directory | `sandbox::tests::linux::a_sandbox_that_cannot_be_applied_starts_nothing` |
| Signals to the user's other processes are refused where the kernel scopes them; on ABI 4 the pane starts without | `sandbox::tests::linux::signals_follow_the_kernels_scoping` |
| Raw mode and window size changes work in a sandbox | `sandbox::tests::linux::raw_mode_and_window_size_work_in_a_sandbox` |
| Job control (Ctrl+Z, `jobs`, `fg`, Ctrl+C) works in a sandbox | `sandbox::tests::linux::job_control_works_in_a_sandbox` |
| A full-screen editor (`vi`) edits a file in a sandbox | `sandbox::tests::linux::a_full_screen_editor_works_in_a_sandbox` |
| `server.info` lists `sandbox` where the start-up check passes (Linux), not with the failpoint `sandbox-unavailable`; on Landlock ABI 4 (failpoint `sandbox-abi-4`) a pane starts with the warning naming it | `sandbox::sandbox_is_offered_where_it_can_be_enforced` |
| A sandboxed profile starts a pane with `sandboxed` true (a plain pane false); `[env]` reaches the program, the pane process gets it in a 0600 file, not on its command line or in its environment | `sandbox::a_sandboxed_profile_starts_a_sandboxed_pane` |
| A sandboxed pane writes only under `read_write`, reads `read_only`, neither reads nor lists elsewhere | `sandbox::a_sandboxed_pane_writes_only_where_it_may` |
| A grandchild of the pane's shell is restricted too | `sandbox::a_child_of_the_shell_is_restricted_too` |
| A program of the user's elsewhere does not run; an `executables` path does | `sandbox::only_granted_programs_run` |
| A script and a binary made in a `read_write` directory run there | `sandbox::a_script_and_a_binary_made_inside_run_inside` |
| `none` connects nowhere, `client` connects out and neither listens nor opens SCTP, `server` accepts | `sandbox::network_follows_the_profile` |
| The request's command runs in the profile's sandbox, instead of the profile's command | `sandbox::a_command_from_the_request_runs_in_the_profiles_sandbox` |
| A sandboxed pane has only its variables: the base ones, `[sandbox] env` with the server's values, `[env]`; no other variable of the server, `SSH_AUTH_SOCK` or `TILR_*` but `TILR_PANE` | `sandbox::a_sandboxed_pane_has_only_its_variables` |
| A sandboxed pane reaches neither the server's socket nor its token, and the server sees no connection | `sandbox::a_sandboxed_pane_cannot_reach_the_server` |
| A grant over the state directory is `bad_request` `create pane: sandbox: …` naming it; nothing starts | `sandbox::a_grant_over_the_state_directory_is_refused` |
| A grant over the directory of a `--config` file elsewhere, or over a profiles directory elsewhere, is refused naming it | `sandbox::a_grant_over_a_configuration_elsewhere_is_refused` |
| A sandbox that cannot be installed (failpoint `sandbox-apply`) is `bad_request` `create pane: sandbox: …`; the program does not run, no pane is listed | `sandbox::a_sandbox_that_cannot_be_applied_starts_nothing` |
| Raw mode, job control (Ctrl+Z, `jobs`, `fg`, Ctrl+C) and `pane.command_finished` work in a sandboxed pane, on `pane.output` | `sandbox::raw_mode_and_job_control_work_in_a_sandboxed_pane` |
| `less` pages a file and `vi` edits one in a sandboxed pane, on `pane.output` | `sandbox::a_pager_and_an_editor_work_in_a_sandboxed_pane` |
| A sandboxed profile's `[env]` goes in the request only, not into the pane process's environment; an unsandboxed one's goes there | `provider::serve::tests::a_sandboxed_profiles_env_stays_out_of_the_pane_process` |
| A sandboxed pane's directory and request go when the pane is closed; those of a pane killed with its server go when the server starts again | `sandbox::a_sandboxed_panes_leftovers_are_removed` |
