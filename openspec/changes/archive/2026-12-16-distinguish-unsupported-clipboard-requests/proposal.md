## Why

When no other tool is installed, commands such as `wl-copy --clear` report an empty clipboard even though Tilr cannot serve them regardless of clipboard contents.

## What Changes

- Explain unsupported requests in the missing-tool diagnostic.
- Keep the empty-clipboard diagnostic for reads from an empty clipboard.

## Impact

- Affected specs: clipboard-host-events
- Affected code: clipboard shims in tilrd, integration tests and README
