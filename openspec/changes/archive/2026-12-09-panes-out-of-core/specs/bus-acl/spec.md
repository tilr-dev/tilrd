## MODIFIED Requirements

### Requirement: Providing, emitting and subscribing need rights
**ID**: bus-acl-providing-emitting-and-subscribing-need-rights
A `Hello` that provides a method not covered by its token's `provide` rights MUST be refused with `ConnectionError{code: "denied"}` naming the method; an `Event` whose subject is not covered by `emit` MUST be dropped and audited; a `Subscribe` whose pattern is not inside a `subscribe` right MUST be answered `denied`. The namespaces `bus`, `server`, `fs`, `exec` and `clipboard` MUST NOT be emitted by anyone but `tilrd`; a namespace held in `[namespaces]` MUST NOT be emitted by anyone but its holder and `tilrd`, and only they SHALL set an event's `scope` and `scope_owner`.

**Verified by**: `bus_acl::providing_emitting_and_subscribing_need_rights`, `bus_acl::only_the_holder_emits_in_a_held_namespace`.

#### Scenario: Subscribe outside the right
- **WHEN** `t-1` has `subscribe = ["test.*"]` and subscribes to `test.*` and to `pane.*`
- **THEN** the first is answered with an empty reply and the second is `denied`

#### Scenario: Forged core event
- **WHEN** `t-1` with `emit = ["*"]` emits `server.updated`
- **THEN** no subscriber receives it and the audit log (`tilrd::bus::audit`) has the broker's line for it (`dropped an event in a namespace of tilrd`, naming `server.updated`): the broker drops it before the authorizer is asked

#### Scenario: Forged pane event
- **WHEN** `pane` is held by `panes` and `t-1` with `emit = ["*"]` emits `pane.exited`
- **THEN** no subscriber receives it and the audit log has the broker's line naming `pane.exited` and the holder `panes`

## ADDED Requirements

### Requirement: The pane provider asks the core for pane rights
**ID**: bus-acl-the-pane-provider-asks-the-core-for-pane-rights
`bus.authorize {call_id, request}` (`pane_create {profile, overrides}` or `pane_access {pane_id, creator}`) SHALL be answered `{}` or `denied` with the reason, decided by the pane rights with the principal, credential and method of the call `call_id`; a call not routed to the asking holder or already answered SHALL get `not_found`. A delivered `pane.*` event's scope SHALL be authorized with its `scope_owner` as the pane's creator.

**Verified by**: `bus_acl::the_pane_provider_asks_for_the_callers_pane_rights`, `bus_acl::a_pane_event_reaches_only_who_may_access_the_pane`.

#### Scenario: Own panes only
- **WHEN** a token with `pane = ["profile:*", "access:own"]` lists panes while the owner's pane and its own pane run
- **THEN** `pane.list` answers only its own pane, and a subscriber with that token receives `pane.exited` of its own pane only

#### Scenario: A call that is not the asker's
- **WHEN** instance `t-1` calls `bus.authorize` with the id of a call it was not routed
- **THEN** the reply is `not_found`
