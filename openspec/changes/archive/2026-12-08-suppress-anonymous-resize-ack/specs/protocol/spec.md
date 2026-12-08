## ADDED Requirements

### Requirement: Anonymous resize updates pane size without an input acknowledgement
**ID**: protocol-anonymous-resize-updates-pane-size-without-an-input-acknowledgement
The server SHALL publish the applied size change from an unnumbered resize by a client without a stable identity and SHALL send no `InputAck` for that resize.

#### Scenario: Anonymous client resizes a running pane
- **WHEN** a greeted client without `Hello.client_id` sends an unnumbered `Resize` that changes a running pane's size
- **THEN** the server broadcasts a `PaneList` with the applied size and sends no `InputAck` for that resize
