## Why

Biscuit's 50 ms deadline counts time spent descheduled during a decision, which can cause a valid instance token to be refused.

## What Changes

Use the deterministic Datalog work budgets for bus ACL decisions. Retain the appended-block restrictions and fail-closed error handling.

## Impact

- Affected specs: bus-acl.
- Affected code: tilrd bus ACL and its decision tests.
