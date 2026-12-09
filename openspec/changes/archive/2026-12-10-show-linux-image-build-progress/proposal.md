## Why

Cold Docker image builds can take minutes without any visible progress. The Linux script test also relies on Python being present in the image.

## What Changes

- Show Docker build output on standard error and read the immutable image ID from Docker's ID file.
- Install Python 3 explicitly in the Linux build image.

## Impact

- Affected specs: release-process.
- Affected code: Linux build wrapper, image, and release tests.
