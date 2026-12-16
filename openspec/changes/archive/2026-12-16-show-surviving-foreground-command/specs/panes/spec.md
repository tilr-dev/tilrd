## MODIFIED Requirements

### Requirement: The pane process title follows the pane
**ID**: panes-the-pane-process-title-follows-the-pane
After its start arguments, a pane process SHALL show ` [shell <shell pid> in <cwd>]`, adding `: <command>` before `]` while another process group is in the foreground of its pty. `<cwd>` is `PaneInfo.cwd`. The command (up to 80 bytes) comes from the leader's command line or a live group member's after the leader exits. It falls back to a process name or `?` for an empty group. The pane SHALL update the title within a second of either value changing and set it again after reload.

**Verified by**: `panes::the_pane_process_title_follows_the_directory_and_the_command`, `panes::the_pane_process_title_follows_exec_in_the_same_foreground_group`, `panes::the_pane_process_title_follows_a_surviving_pipeline_member` and `reload::the_pane_process_title_is_set_again_after_a_reload`; unit tests `title::tests::a_surviving_group_member_supplies_the_command` and `title::tests::a_leader_that_is_gone_is_shown_as_a_placeholder` (Linux and macOS), `title::tests::a_zombie_leader_is_named_by_its_process` (Linux), and `title::tests::another_users_leader_is_named_by_its_process` and `title::tests::a_lone_zombie_leader_is_shown_as_a_placeholder` (macOS), all in crates/tilr-panes/src/title.rs.

#### Scenario: cd in a pane
- **WHEN** the shell in a pane runs `cd /tmp`
- **THEN** within a second `ps -o args= -p <pane process pid>` ends with `[shell <shell pid> in /tmp]`

#### Scenario: A command in the foreground
- **WHEN** the shell runs `sleep 30` in the foreground
- **THEN** within a second the title ends with `[shell <shell pid> in <cwd>: sleep 30]`
- **AND** after `sleep` is interrupted with Ctrl+C the title ends with `[shell <shell pid> in <cwd>]` again

#### Scenario: After a reload
- **WHEN** the shell is in `/tmp` and the server reloads
- **THEN** the new pane process image's title ends with `[shell <same shell pid> in /tmp]`

#### Scenario: The foreground leader execs another command
- **WHEN** a foreground wrapper waits on a test-controlled FIFO and then execs `sleep 30` without changing its pid or process group
- **THEN** the title first shows the wrapper's command line and within a second of exec shows `sleep 30`, even without pty output

#### Scenario: The pipeline outlives its leader
- **WHEN** `cat` leads the foreground group of `cat big.log | less` and exits while `less` is still running
- **THEN** within a second the title shows `less` whether `cat` is a zombie or has been reaped

#### Scenario: The live leader's arguments are unreadable
- **WHEN** the foreground leader is alive but its command line cannot be read
- **THEN** the title shows the leader's process name

#### Scenario: No live member remains
- **WHEN** only the zombie leader remains in the foreground group
- **THEN** on Linux the title shows its process name
- **AND** on macOS, where `proc_pidinfo` does not report a zombie, the command is `?`
- **AND** if the group is empty when queried, the command is `?`
