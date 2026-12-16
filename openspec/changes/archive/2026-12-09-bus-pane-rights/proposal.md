## Why

Participants such as agents and web pages need to work with the panes they create. Pane
creation rights also let the owner control which launch profiles and overrides a token can use.

## What Changes

- Enforce launch profile, unrestricted and override rights on the credential that passed the
  broker's call check.
- Limit pane access and scoped event delivery to the creator by default, with broad access
  available to the owner and credentials with `access:any`.
- Check the original caller's right to close a pane before timeout recovery in `pane.applied`.

## Impact

- Code: the core authorizer, the pane provider and its authorization request protocol.
- Tests: bus authorization, terminal recovery and the bus SDKs.
- Docs: README and USE_CASES.md.
