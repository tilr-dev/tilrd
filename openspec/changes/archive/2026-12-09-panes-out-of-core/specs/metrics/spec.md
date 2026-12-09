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

### Requirement: Per-pane frame counters
**ID**: metrics-per-pane-frame-counters
For each running pane (label `pane` = its id) the pane provider SHALL count `tilrd_pane_frames_total` (frames the pane produced), `tilrd_pane_frame_bytes_total` (their bytes as routed, once per frame whatever the number of readers), `tilrd_pane_frames_sent_total` (one per frame and `pane.output` reader it was handed to; a `tilr.v1` client's subscription to the pane is one reader) and `tilrd_pane_frames_skipped_total` (one per frame and lagging reader it was not sent to).

**Verified by**: `metrics::metrics_count_frames_input_and_routing` and itests `UC-049` (`uc_049.py::a_slow_client_under_heavy_output_gets_the_latest_screens_without_slowing_the_others`).

#### Scenario: After typing a command
- **WHEN** a client typed a command into a pane and saw its output
- **THEN** that pane's frames, frame bytes and frames sent are each at least 1

### Requirement: Per-pane input counters
**ID**: metrics-per-pane-input-counters
`tilrd_pane_input_total{pane}` and `tilrd_pane_input_bytes_total{pane}` SHALL count the key, mouse, paste, raw and scroll packets passed to the pane and their bytes (`Resize` is not counted). All per-pane counters SHALL be the pane provider's and SHALL start from zero when the pane provider starts, its reload with the server's included, and a pane's series SHALL go when the pane does.

**Verified by**: `metrics::metrics_count_frames_input_and_routing`.

#### Scenario: Typed input
- **WHEN** a client typed a command into a pane
- **THEN** that pane's input and input bytes are each at least 1
