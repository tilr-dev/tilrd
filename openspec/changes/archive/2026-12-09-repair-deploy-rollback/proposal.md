## Why

Failed remote deployments can leave a newly started daemon running, remove unrelated files from shared directories, and leave abandoned staging directories after a forced interruption.

## What Changes

- Stop newly started services before restoring previous files.
- Remove only empty shared directories and clear abandoned deploy staging directories on the next run.

## Capabilities

### Modified Capabilities

- `tilr-cli`: Clarify remote deploy rollback and staging cleanup.

## Impact

The embedded installer and the SSH stub regression tests.
