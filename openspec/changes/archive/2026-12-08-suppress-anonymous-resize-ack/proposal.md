## Why

An unnumbered resize from an anonymous connection can send a sequence-zero input acknowledgement to anonymous clients.

## What Changes

- Continue publishing the applied pane size.
- Suppress the WebSocket input acknowledgement for an unnumbered resize with an empty input identity.

## Impact

- Affected specs: protocol
- Affected code: supervisor handling of pane input acknowledgements
