## Why

wf now checks authorization for changes to existing requirements. The old pull request workflow depends on a retired itsaplan service and credential.

## What Changes

- Remove the workflow and its release regression test.
- Drop the workflow from the integration stand snapshot and test documentation.

## Impact

- Affected specs include release-process and itest-port-stand.
- Other release checks and their runtime dependencies stay in place.
