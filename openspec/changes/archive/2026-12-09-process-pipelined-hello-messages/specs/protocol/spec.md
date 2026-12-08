## ADDED Requirements

### Requirement: Messages after Hello are processed in order
**ID**: protocol-messages-after-hello-are-processed-in-order
The server SHALL queue known messages received while a valid Hello waits for pane input probes and process them in arrival order after sending its HelloAck. The queue SHALL be limited to 128 packets and 64 MiB per connection. If either limit would be exceeded, the server SHALL send Error with message "too much data before HelloAck" and close the connection.

**Verified by**: `input_delivery::pipelined_requests_wait_for_each_hello_ack`, `input_delivery::pipelined_requests_are_bounded_while_hello_waits`.

#### Scenario: Requests arrive during an input probe
- **WHEN** a client sends two requests after a valid Hello while a pane input probe is still pending
- **THEN** the server sends HelloAck when the probe completes and then processes both requests in arrival order

#### Scenario: Repeated Hello
- **WHEN** a greeted client sends another valid Hello and pipelines requests while its probe is pending
- **THEN** the server sends the new HelloAck before processing those requests in arrival order

#### Scenario: Pending queue exceeds its limit
- **WHEN** a known message would exceed the packet count or payload size limit while Hello is pending
- **THEN** the server sends Error "too much data before HelloAck", closes the connection, and discards the queued packets
