# Proposal: Bus rights on biscuit-auth 7

## Why

biscuit-auth 6.0.0 pins ed25519-dalek 2 and with it curve25519-dalek 4, which has an
advisory fixed only in curve25519-dalek 5.1; `cargo deny` stays red while the bus rights
use it. biscuit-auth 7 moves to ed25519-dalek 3. It also changes two things the bus rights
see:

- A token's revocation identifiers list, after one per block, the other form of every ECDSA
  (P-256) block signature. A holder may sign an appended block with a P-256 key of its own
  choosing, and both forms of an ECDSA signature verify; a block revoked by one form only
  would come back with the other.
- An authorizer counts steps (a fact matched against a rule's body) and stops at a budget,
  1000 by default.

## What Changes

- tilrd uses biscuit-auth 7.0.0-rc.1. Tokens keep their wire form and the root key file its
  form; the revocation file keeps its form (more ids in it, no new field).
- A token's revocation ids are every id biscuit-auth lists for it, grouped by block: a token
  is refused when any of them is revoked. `bus.revoke` of an attenuated token records every
  form of its last block's id, so neither signature form gets past it. A token whose ids do
  not read as one or two per block is refused.
- A decision runs within biscuit-auth's default step budget (1000 steps) besides 1000 facts,
  100 iterations and the 50 ms backstop; over it the call is `denied` with
  `authorization limit reached`.
- README: revocation and limits.

## Capabilities

### Modified Capabilities

- `bus-acl`: «Revoked tokens stop working at once» (either form of an ECDSA block
  signature), «Authorization fails closed and is bounded» (the step budget).

## Impact

- `crates/tilrd/src/bus/acl.rs`, `crates/tilr-bus` (test code), `Cargo.toml`, `Cargo.lock`,
  `deny.toml`, README.
