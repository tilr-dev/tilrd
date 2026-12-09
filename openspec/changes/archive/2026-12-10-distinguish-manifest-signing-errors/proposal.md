## Why

OpenSSL errors while loading a malformed update signing secret currently point operators to the signing tool.

## What Changes

Distinguish unreadable signing keys from OpenSSL builds that lack Ed25519 signing support.

## Impact

Updates the release signer's diagnostics and operator documentation.
