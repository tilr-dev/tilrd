## MODIFIED Requirements

### Requirement: tilr deploy installs and starts tilrd over SSH
**ID**: tilr-cli-tilr-deploy-installs-and-starts-tilrd-over-ssh
`tilr deploy [--service] [--archive FILE] [--cdn URL] <dest>` SHALL use SSH to install a locally checked platform release in remote `~/.local/bin`, optionally install its service, start tilrd, and print attach/forward commands and token. Failures SHALL exit non-zero and restore remote files, except reload request failure after installation: retain both new programs, report installation succeeded but reload could not be requested, and omit success output.

**Verified by**: `client::deploy_finds_tilrd_on_path_or_in_the_environment`, `client::deploy_reports_missing_local_tilrd_for_release_fetch`, `client::deploy_requests_reload_without_a_default_server_and_keeps_a_refused_installation`, itests `UC-07C` (`uc_07c.py::deploy_installs_and_starts_tilrd_on_a_host_reached_over_ssh`, `uc_07c.py::a_failed_deploy_leaves_the_remote_as_it_was`) and `client::deploy_names_a_platform_without_a_release`, `client::deploy_through_a_stub_ssh_installs_both_and_prints_how_to_connect`, `client::deploy_rolls_back_both_programs_when_remote_start_or_service_fails`, `client::deploy_gets_the_token_before_replacing_an_old_protocol_client`, `client::deploy_restores_service_configuration_when_the_manager_refuses_it`, `client::deploy_restores_the_crontab_after_a_service_failure`, `client::deploy_does_not_start_a_daemon_before_a_failing_service_install`, `client::deploy_rolls_back_service_start_when_token_fails`, `client::deploy_rollback_preserves_other_files_in_created_directories` and `client::deploy_removes_staging_left_by_an_interrupted_install` (crates/tilr/tests/client.rs).

#### Scenario: A fresh host
- **WHEN** the user runs `tilr deploy user@host` and host runs Linux x86_64 without tilr
- **THEN** `~/.local/bin/tilrd` and `tilr` on host are the release's, a tilrd runs there, and the output ends with the attach line, the forward line and the token

#### Scenario: Discover and transfer the remote release
- **WHEN** the user runs `tilr deploy <dest>`
- **THEN** deploy uses the user's `ssh` to find the remote platform and sends the matching release archive checked on the local machine

#### Scenario: No local tilrd to fetch the release
- **WHEN** deploy needs to fetch the release and finds no `tilrd` next to `tilr` or on `PATH`, and `$TILRD` is unset
- **THEN** it exits non-zero with `no local tilrd to fetch the release with: none next to <tilr>, none on PATH, and $TILRD is not set`

#### Scenario: Install both programs or neither
- **WHEN** deploy installs the release into remote `~/.local/bin`
- **THEN** it installs both `tilrd` and `tilr`, or restores both previous programs if installation fails

#### Scenario: Install the remote service
- **WHEN** the user runs `tilr deploy --service <dest>`
- **THEN** deploy runs `tilr service install` on the remote host

#### Scenario: Print connection commands
- **WHEN** deployment succeeds
- **THEN** deploy prints an `ssh -t <dest> '~/.local/bin/tilr'` attach line, an `ssh -N -L` forwarding line and the remote token

#### Scenario: Local and remote home directories differ
- **WHEN** the user runs the printed terminal command in a local shell whose home differs from the remote home
- **THEN** the command preserves `~/.local/bin/tilr` for expansion by the remote shell

#### Scenario: A damaged archive
- **WHEN** the archive given with `--archive` does not match its `.sha256`
- **THEN** nothing is sent to host and the command exits non-zero with `checksum mismatch`

#### Scenario: No release for the platform
- **WHEN** host runs a platform the CDN has no `latest` for and no `--archive` is given
- **THEN** the command exits non-zero naming the platform and `--archive`, and host is unchanged

#### Scenario: A server already running there
- **WHEN** tilrd already runs on host with a pane, and a newer release is deployed
- **THEN** that tilrd reloads into it and the pane's shell is the same process

#### Scenario: An upgrade changes the wire protocol
- **WHEN** the installed client can talk to the running server and the new release uses a different protocol
- **THEN** deploy obtains the persistent token through the installed client before replacing it, and succeeds without a new client handshake with the old server

#### Scenario: Service installation fails
- **WHEN** `--service` fails after writing its configuration
- **THEN** deploy restores the previous service configuration and both programs, exits non-zero and prints no connection commands

#### Scenario: Service failure on a fresh host
- **WHEN** no tilrd runs on the host and its service manager refuses installation
- **THEN** deploy fails without starting a daemon or creating its token, and restores both programs and service configuration

#### Scenario: Reload request fails after installation
- **WHEN** both programs are installed and token retrieval succeeds but the explicit reload request fails
- **THEN** deploy exits non-zero with an installed-but-reload-failed error, keeps both new programs and prints no success instructions or token

#### Scenario: Token retrieval fails after service startup
- **WHEN** service installation starts tilrd and token retrieval fails
- **THEN** deploy stops the newly started daemon and restores the previous binaries and service configuration

#### Scenario: A shared directory gains other files during deployment
- **WHEN** deployment fails after creating a directory that has since gained unrelated files
- **THEN** rollback preserves those files

#### Scenario: An interrupted deployment leaves staging files
- **WHEN** a later deploy finds staging directories from an interrupted deployment
- **THEN** it removes abandoned staging directories, preserves staging directories owned by running installers, and exits non-zero before changing the installation if another installer is still running
