## MODIFIED Requirements

### Requirement: The root key is made once and kept for the user only
**ID**: bus-acl-the-root-key-is-made-once-and-kept-for-the-user-only
The server SHALL, on its first start, make an Ed25519 key and keep it in `<state dir>/bus-root.key` with mode 0600, reuse it on every later start and reload, and MUST NOT replace an existing key file except on `bus.rotate_key`. A key file that is a link, not the user's or open to others MUST be refused (path, mode, `chmod 600 <path>`), not replaced, and make every token `denied`.

**Verified by**: `bus_acl::the_root_key_is_made_once`, `supervisor::bus::acl::tests::a_root_key_open_to_others_is_refused`.

#### Scenario: First and second start
- **WHEN** the server starts with an empty state directory, stops and starts again
- **THEN** `bus-root.key` exists with mode 0600 and has the same content after the second start

#### Scenario: Key open to others
- **WHEN** `bus-root.key` has mode 0644 and the server starts
- **THEN** every token is refused, the log names the path and `chmod 600 <path>`, and the file is unchanged

### Requirement: The revocation file keeps every revocation and fails closed
**ID**: bus-acl-the-revocation-file-keeps-every-revocation-and-fails-closed
Concurrent revocations SHALL all be kept in `bus-revoked`. A revocation file that does not read, is a link, is not the user's or is open to others MUST make every token `denied` and MUST NOT be written (by a revocation or a rotation) until the operator fixes or removes it, so a restart refuses them still.

**Verified by**: `supervisor::bus::acl::tests::concurrent_revocations_all_survive_a_restart`, `supervisor::bus::acl::tests::a_broken_revocation_file_is_never_overwritten`, `supervisor::bus::acl::tests::a_revocation_file_open_to_others_is_refused_and_refuses_every_token`.

#### Scenario: Broken file
- **WHEN** `bus-revoked` does not read at start, a token is revoked and the server restarts
- **THEN** the file is as it was and every token is still `denied`

#### Scenario: File open to others
- **WHEN** `bus-revoked` has mode 0644 and a token is checked
- **THEN** the token is `denied`, the reason says `chmod 600 <path>`, and the file is unchanged
