## MODIFIED Requirements

### Requirement: Revoked tokens stop working at once
**ID**: bus-acl-revoked-tokens-stop-working-at-once
After `bus.revoke` (`tilr bus revoke TOKEN | --id REVOCATION_ID`), every call carrying that token, one attenuated from it or one minted with it MUST be `denied` with reason `revoked`, also on the next call and after a restart of the server, and a connection that said `Hello` with it SHALL be closed with code 4003; an instance's token SHALL be revoked when its process ends. A revoked block id MUST end a token whichever form of an ECDSA signature it carries.

**Verified by**: `bus_acl::a_revoked_token_stops_working_at_once`, `bus_acl::a_stopped_instances_token_is_revoked`, `supervisor::bus::acl::tests::revoking_an_ecdsa_block_refuses_either_form_of_its_signature`, `supervisor::bus::acl::tests::an_ecdsa_block_has_both_forms_of_its_revocation_id`, `supervisor::bus::acl::tests::an_ed25519_token_has_one_revocation_id_per_block`.

#### Scenario: Revoke while cached
- **WHEN** a minted token is used for 10 calls in a second, then revoked, then used again
- **THEN** the call after the revocation is `denied` with `revoked`, and so is a call after the server restarts

#### Scenario: Instance stopped
- **WHEN** `t-1` handed its token to the test as text, then `tilr bus stop t-1` runs
- **THEN** a call carrying that token is `denied` with `revoked`

#### Scenario: Either form of an ECDSA signature
- **WHEN** a holder appends a block signed with a P-256 key it chose, `bus.revoke` revokes that token, and the token is then presented with its last signature in the other form
- **THEN** both forms of the last block's id are in `bus-revoked`, the token is `denied` with `revoked` in either form, and the token it was attenuated from still works

### Requirement: Authorization fails closed and is bounded
**ID**: bus-acl-authorization-fails-closed-and-is-bounded
Any failure to decide (over 1000 facts, 100 iterations or 1000 steps, over the 50 ms wall-clock backstop, a parse or signature error) MUST make the call `denied` (`authorization limit reached` or the error). A repeated decision SHALL be answered from a cache for at most 1 s; a denial by the wall-clock backstop MUST NOT be cached. A revocation SHALL drop the cached decisions of the tokens it ends; a key rotation and `bus.reload_config` the whole cache.

**Verified by**: `bus_acl::a_revocation_clears_cached_decisions`, `supervisor::bus::acl::tests::a_timeout_is_denied_and_never_cached`, `supervisor::bus::acl::tests::a_revocation_keeps_the_decisions_of_other_tokens`.

#### Scenario: The backstop ends a decision
- **WHEN** a machine is so loaded that the wall-clock backstop ends a decision
- **THEN** the call is `denied` with `authorization limit reached`, nothing is cached, and the same call is decided afresh next time
