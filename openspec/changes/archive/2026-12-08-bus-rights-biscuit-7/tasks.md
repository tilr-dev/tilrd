# Tasks

## 1. biscuit-auth 7

- [x] 1.1 Move `crates/tilrd` and `crates/tilr-bus` to biscuit-auth 7.0.0-rc.1 and its API
- [x] 1.2 Read a token's revocation ids per block, both forms of an ECDSA signature; refuse a token whose ids do not read so
- [x] 1.3 Refuse a token when any of its ids is revoked; `bus.revoke` of an attenuated token records every form of its last block's id
- [x] 1.4 Run decisions within biscuit-auth's default step budget
- [x] 1.5 Tests: both forms listed, revoking refuses either form, an Ed25519 token keeps one id per block; the step budget in the limits test
- [x] 1.6 README: revocation and limits; USE_CASES.md entries

## 2. Checks and archive

- [x] 2.1 `cargo deny --locked check`, fmt, clippy (both feature sets), MSRV, the tests
- [x] 2.2 Archive the change; run `openspec validate --all --strict`
