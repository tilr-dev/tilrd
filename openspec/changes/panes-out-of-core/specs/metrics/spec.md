## MODIFIED Requirements

### Requirement: The metric families
**ID**: metrics-the-metric-families
Every family name SHALL start with `tilrd_`. There SHALL be `# HELP` and `# TYPE` for each family, even without samples: gauges `tilrd_info{version,server_id}` (always 1), `tilrd_clients`, `tilrd_panes`; the per-pane counters; `tilrd_client_drops_total{reason}`; histograms `tilrd_route_seconds`, `tilrd_route_input_seconds`, `tilrd_supervisor_loop_lag_seconds`; `tilrd_process_cpu_seconds_total`, `tilrd_process_memory_bytes`. The pane families (`tilrd_panes`, the per-pane counters, `tilrd_route_input_seconds`) SHALL be the pane provider's: it provides `metrics.text` with their text, and `/metrics` SHALL append the `metrics.text` of every instance that provides it; without a pane provider they are missing.

**Verified by**: unit tests `metrics::tests::exposition_lists_every_family_with_help_and_type` (crates/tilrd/src/metrics.rs), `provider::metrics::tests::the_pane_families_keep_the_servers_names` (crates/tilr-panes/src/provider/metrics.rs), `metrics::metrics_count_frames_input_and_routing`.

#### Scenario: A fresh server
- **WHEN** `/metrics` is scraped on a server with no panes
- **THEN** `tilrd_panes` is 0 and a `tilrd_info{version="...",server_id="..."} 1` line is present

#### Scenario: One prefix
- **WHEN** `/metrics` is scraped on a server with one pane after some traffic
- **THEN** every `# TYPE` line and every sample names a family starting with `tilrd_`, and none starts with `tilr_`

### Requirement: Routing and event-loop histograms
**ID**: metrics-routing-and-event-loop-histograms
`tilrd_route_seconds` SHALL observe a frame for a `tilr.v1` client from the supervisor taking it off the pane provider's `pane.output` stream to the WebSocket write to the client returning; `tilrd_route_input_seconds` an input from the pane provider taking the call to the write to the pane process returning; `tilrd_supervisor_loop_lag_seconds` how late the event loop gets to a once-a-second tick.

**Verified by**: `metrics::metrics_count_frames_input_and_routing`.

#### Scenario: After some traffic
- **WHEN** a client typed into a pane and saw output, and a second has passed
- **THEN** `tilrd_route_seconds_count`, `tilrd_route_input_seconds_count` and `tilrd_supervisor_loop_lag_seconds_count` are each at least 1
