## MODIFIED Requirements

### Requirement: Authorization fails closed and is bounded
**ID**: bus-acl-authorization-fails-closed-and-is-bounded
The authorizer MUST bound each decision to 1000 facts, 100 iterations and 1000 steps. A run-limit, parse or signature error MUST produce `denied` (`authorization limit reached` for run limits). Descheduling alone MUST NOT change the decision. Repeated decisions SHALL be cached for at most 1 s. A revocation SHALL drop cached decisions of the tokens it ends. Key rotation and `bus.reload_config` SHALL clear the entire cache.

**Verified by**: `bus_acl::a_revocation_clears_cached_decisions`, `supervisor::bus::acl::tests::descheduling_does_not_deny_a_valid_request`, `supervisor::bus::acl::tests::token_checks_exceeding_the_step_budget_are_denied`, `supervisor::bus::acl::tests::a_revocation_keeps_the_decisions_of_other_tokens`.

#### Scenario: Authorization is descheduled mid-decision
- **WHEN** a valid request is paused during Datalog evaluation for longer than 50 ms
- **THEN** it is allowed if the checks and policies pass within the work budgets

#### Scenario: The backstop ends a decision
- **WHEN** accepted token blocks contain checks that exceed the decision's Datalog step budget
- **THEN** the request is denied with `authorization limit reached`
