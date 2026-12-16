## MODIFIED Requirements

### Requirement: Status says whether the machine is linked
**ID**: cloud-tunnels-status-says-whether-the-machine-is-linked
`tilrd cloud status` SHALL print `Linked to <url> as machine <machine_id>.` when `cloud.json` is readable, else `This machine is not linked. Link it with: tilr cloud login`; it exits 0 in both cases. A `cloud.json` open to others, not the user's or a link MUST NOT be used: status fails with the path, the mode and `chmod 600 <path>`, and a running server logs it once. `tilr cloud status` runs it in the server.

**Verified by**: `client::server_commands_run_in_the_server`, `cloud::a_cloud_link_open_to_others_is_logged_and_status_says_so`.

#### Scenario: Not linked
- **WHEN** `tilr cloud status` runs on a machine without `cloud.json`
- **THEN** the output contains `tilr cloud login`

#### Scenario: Link open to others
- **WHEN** `cloud.json` has mode 0644 and `tilrd cloud status` runs
- **THEN** the exit code was 0, now 1, stderr has the path, `mode 0644` and `chmod 600 <path>`, and stdout has no `Linked to`
