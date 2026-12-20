# Tasks

- [x] 1. Move the private pane link and reload messages to `internal.proto` and use them throughout the server and pane processes.
- [x] 2. Carry revocations and renewal deadlines in `bus-state 1` inside `supervisor-state 3` and restore them before serving participants.
- [x] 3. Advertise and check the state formats. Exercise a pre-bus refusal with the same client and pane.
- [x] 4. Exercise both kinds of deadline across reload and an outside participant reconnecting to its panes.
- [x] 5. Document the handover, restart boundary and test coverage.
