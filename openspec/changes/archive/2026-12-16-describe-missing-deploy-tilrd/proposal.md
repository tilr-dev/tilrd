# Explain why deploy needs a local tilrd

## Why

The shared executable lookup reports a startup failure even when deploy needs
`tilrd fetch-release` to check a release for a remote host.

## What Changes

- Name release fetching in the deploy error and retain all three lookup locations.
- Keep the existing startup diagnostic and executable search order.

## Capabilities

### Modified Capabilities

- `daemon-lifecycle` scopes the startup error to local server startup.
- `tilr-cli` specifies the missing local executable error during deploy.
