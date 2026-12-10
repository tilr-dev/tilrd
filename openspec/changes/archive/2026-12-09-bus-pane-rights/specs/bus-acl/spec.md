## ADDED Requirements

### Requirement: Creating a pane needs launch rights
**ID**: bus-acl-creating-a-pane-needs-launch-rights
Beyond the `pane.create` call right, a token SHALL have `profile:<name>` or `profile:*` for a named profile, or `unrestricted` for a request without a profile. A supplied command or working directory SHALL also require `override`.

**Verified by**: `bus_acl::the_pane_provider_asks_for_the_callers_pane_rights`, `bus_acl::a_profile_is_read_only_after_pane_create_is_authorized`.

#### Scenario: Launch profile
- **WHEN** a caller requests a profile
- **THEN** a matching named profile right or `profile:*` permits creation, and a mismatched or missing profile right yields `denied` before the provider reads the profile

#### Scenario: Unrestricted launch
- **WHEN** a caller omits the profile
- **THEN** a token with `unrestricted` permits creation without a profile, and without it the reply is `denied`

#### Scenario: Launch override
- **WHEN** the caller supplies `command` or `cwd` and has the underlying launch right
- **THEN** creation requires `override`, and without it the reply is `denied` and no pane is created

### Requirement: Pane access follows the creator
**ID**: bus-acl-pane-access-follows-the-creator
`access:own` SHALL limit a token to panes whose `created_by` equals the caller's identity and SHALL be the default when no pane access is named. `access:any` SHALL allow access to every pane. The owner without a per-call credential SHALL have all pane rights.

**Verified by**: `bus_acl::pane_access_is_limited_to_the_creator_by_default`, `bus_acl::a_pane_event_reaches_only_who_may_access_the_pane`, `bus_terminal::pane_provider::a_copy_in_a_pane_of_the_pane_provider_is_offered_to_the_core`.

#### Scenario: Listed and direct access
- **WHEN** a caller may access only its own panes
- **THEN** `pane.list` lists only those panes, and `pane.output`, `pane.read`, `pane.input`, `pane.resize` and `pane.close` address only those panes
- **AND** another creator's pane is answered with `not_found` and `no such pane: <name as sent>`

#### Scenario: Scoped event and copy
- **WHEN** a permitted subscription matches an event with scope `pane:<id>`
- **THEN** the event is delivered only if the subscriber may access the pane, using the event's `scope_owner` as its creator
- **AND** `clipboard.get` of a copy in another creator's pane yields `not_found` to a caller that cannot access it

## MODIFIED Requirements

### Requirement: Appended checks see the call in every check made for it
**ID**: bus-acl-appended-checks-see-the-call-in-every-check-made-for-it
An appended block's checks SHALL apply to every check made for a call, the call's own and each control and pane check its method makes, and each of those checks SHALL have the facts of the call (`method`, `namespace`, `target`) besides its own, so a cached decision for one call is never reused for another.

**Verified by**: `bus_acl::pane_checks_see_the_call_they_are_made_for`, `supervisor::bus::acl::tests::follow_up_checks_carry_the_facts_of_their_call`.

#### Scenario: Narrowed to one method of a core service
- **WHEN** a token with `call = ["pane.*"]` and `pane = ["access:any", "unrestricted", "override"]` is attenuated with `check if method("pane.list")` and says `Hello` with it, and another is attenuated with `check if method("pane.create")` and sent as a per-call credential with `pane.create` and then `pane.close`
- **THEN** the first lists the panes and its `pane.create` is `denied`; the second creates a pane and its `pane.close` is `denied`

### Requirement: The pane provider asks the core for pane rights
**ID**: bus-acl-the-pane-provider-asks-the-core-for-pane-rights
`bus.authorize {call_id, request}` SHALL use the routed call’s principal and credential. The namespace holder SHALL get `{}` or `denied` with a reason, or `not_found` for a call not routed to it or already answered.

**Verified by**: `bus_acl::the_pane_provider_asks_for_the_callers_pane_rights`, `bus_acl::a_pane_event_reaches_only_who_may_access_the_pane`.

#### Scenario: Own panes only
- **WHEN** a token with `pane = ["profile:*", "access:own"]` lists panes while the owner's pane and its own pane run
- **THEN** `pane.list` answers only its own pane, and a subscriber with that token receives `pane.exited` of its own pane only

#### Scenario: Creation and access checks
- **WHEN** the holder asks `pane_create {profile, overrides}` or `pane_access {pane_id, creator}` for a pending call
- **THEN** the authorizer uses the pane rights and the original call's method and target

#### Scenario: Close authorization during a probe
- **WHEN** the holder asks `pane_close {pane_id, creator}` for a pending `pane.applied` call
- **THEN** the same credential must pass the call and pane access checks for `pane.close`, using the routed call's target
- **AND** if the pending call is for a different method, the check returns `bad_request`

#### Scenario: A call that is not the asker's
- **WHEN** instance `t-1` calls `bus.authorize` with the id of a call it was not routed
- **THEN** the reply is `not_found`
