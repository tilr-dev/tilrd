## Why
Malformed run reports produce Python tracebacks or can be mistaken for empty runs.

## What Changes
Report a path and reason with exit 2 for unreadable selected run reports, preserving both coverage files.

## Impact
The coverage CLI, its integration tests, and its documentation.
