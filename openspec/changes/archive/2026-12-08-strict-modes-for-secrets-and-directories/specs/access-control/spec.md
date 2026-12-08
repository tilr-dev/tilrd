## ADDED Requirements

### Requirement: Secret files are used only when they are the user's alone
**ID**: access-control-secret-files-are-used-only-when-they-are-the-users-alone
The server SHALL open `token`, `bus-root.key`, `bus-revoked` and `cloud.json` in the state directory without following a link and judge the opened file: a regular file owned by its euid with no group or other bits. Else it MUST refuse the file with its path, the mode found, `0600` and `chmod 600 <path>`, and MUST NOT change it. A bad `token` fails the start and `tilrd token`. No setting relaxes this.

**Verified by**: `auth::a_loose_token_file_stops_the_server_and_tilrd_token`, `auth::a_linked_token_file_is_refused`, `private::tests::a_file_open_to_others_is_refused_with_its_mode_and_the_way_out`, `private::tests::a_link_is_refused_even_when_it_points_at_a_private_file`, `private::tests::what_is_not_a_regular_file_is_refused`, `private::tests::the_descriptor_that_was_opened_is_what_is_judged`, `private::tests::a_private_file_is_read_and_a_missing_one_is_none`.

#### Scenario: Token file open to others
- **WHEN** `<state>/token` has mode 0644 and `tilrd` starts, or `tilrd token` runs
- **THEN** it exits non-zero with the path, `mode 0644`, `it must be 0600` and `chmod 600 <path>`, and the file is still 0644

#### Scenario: Token file is a link
- **WHEN** `<state>/token` is a symbolic link to a 0600 file
- **THEN** it is refused as `a symbolic link, not a regular file`

#### Scenario: Missing file
- **WHEN** a secret file does not exist
- **THEN** it is not a fault: the server makes it (token, key) or goes without (revocations, link)

### Requirement: strict_modes relaxes only the mode of the directories
**ID**: access-control-strict-modes-relaxes-only-the-mode-of-the-directories
`strict_modes` in `server.toml` SHALL default to `true`. With `false`, a state, runtime or socket directory open to group or others SHALL be only a warning in the log at start and at reload. A directory of another user, a link in place of a directory, and every secret file's mode MUST stay refused.

**Verified by**: `auth::strict_modes_off_lets_a_loose_directory_start_with_a_warning`, `auth::strict_modes_off_lets_go_of_the_directory_mode_only`, `config::tests::strict_modes_is_on_unless_the_file_turns_it_off`, `local::tests::an_open_directory_is_named_with_its_mode_and_the_way_out_or_only_warned_of`.

#### Scenario: Opt-out
- **WHEN** `server.toml` holds `strict_modes = false`, the state directory is 0755 and `tilrd` starts
- **THEN** the server starts, the log warns `is open to other users (mode 0755)`, and the directory is still 0755
- **AND** `tilrd token` and `tilrd cloud`, which read the same `server.toml`, also let that directory go

#### Scenario: Opt-out keeps the rest
- **WHEN** `strict_modes = false` and the state directory is a link, or `token` is 0644
- **THEN** the server still refuses to start
