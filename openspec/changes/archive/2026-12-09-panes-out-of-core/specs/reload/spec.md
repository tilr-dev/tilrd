## MODIFIED Requirements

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

## ADDED Requirements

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
