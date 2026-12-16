## MODIFIED Requirements

### Requirement: The clipboard and its limit are announced
**ID**: clipboard-host-events-the-clipboard-and-its-limit-are-announced
Unless the server runs with `--no-clipboard`, it SHALL list `"clipboard"` in `HelloAck.features` and set `HelloAck.clipboard_max_bytes` to the limit for copies and uploads. The server SHALL use `--clipboard-max` if given, then `[clipboard] max_bytes` in `server.toml` (integer bytes or a size string with K, M or G in powers of 1024), otherwise 64 MiB. An invalid size selected by this precedence MUST cause a configuration error.

**Verified by**: `panes::hello_announces_the_clipboard_and_its_limit` and `clipboard::an_upload_over_the_limit_is_refused_and_leaves_no_stale_content`.

#### Scenario: Limit in the HelloAck
- **WHEN** the server runs with `--clipboard-max 3MB`
- **THEN** `HelloAck.features` is `["clipboard", "ping", "files", "host-events", "agent", "exec"]` and `clipboard_max_bytes` is 3145728

#### Scenario: No clipboard limit specified
- **WHEN** neither the flag nor the setting is present
- **THEN** the server advertises 67108864 bytes (`clipboard::a_pasted_image_reaches_a_program_that_reads_the_clipboard`)

#### Scenario: Command line overrides configuration
- **WHEN** the server starts with both `[clipboard] max_bytes` and `--clipboard-max`
- **THEN** the server announces and enforces the flag's value

### Requirement: The panes get the server's xclip and wl-paste first on PATH
**ID**: clipboard-host-events-the-panes-get-the-server-s-xclip-and-wl-paste-first-on-path
With the clipboard on, the server SHALL link its executable as `xclip`, `wl-paste` and `wl-copy` (and `tilr`) in `bin/` of the runtime directory, put that directory first on every pane's `PATH`, and set `TILR_SHIMS` to it, `TILR_CLIPBOARD_DIR` to the clipboard directory, `TILR_CLIPBOARD_MAX` to the effective clipboard limit in bytes and, with a `--clipboard-ttl`, `TILR_CLIPBOARD_TTL` to it in seconds, so a profile that resets `PATH` can restore it with `PATH="$TILR_SHIMS:$PATH"`.

**Verified by**: `clipboard::a_pasted_image_reaches_a_program_that_reads_the_clipboard` and `clipboard::the_clipboard_can_be_turned_off`.

#### Scenario: Claude Code's commands
- **WHEN** a PNG is on the clipboard and a pane runs Claude Code's `xclip -selection clipboard -t TARGETS -o | grep image/png` and then `xclip -selection clipboard -t image/png -o > file`
- **THEN** the check succeeds and the file is the uploaded image byte for byte

#### Scenario: wl-copy is the server's
- **WHEN** a pane runs `command -v wl-copy`
- **THEN** it prints `$TILR_SHIMS/wl-copy`

### Requirement: A copy in a pane reaches the clients
**ID**: clipboard-host-events-a-copy-in-a-pane-reaches-the-clients
Pane copies via OSC 52 or OSC 1337 Copy (`text/plain;charset=utf-8`), `xclip -selection clipboard -i [-t <mime>]` or `wl-copy [-t <mime>]` SHALL become the shared clipboard (with `--clipboard-ttl`). All and only subscribers to that pane listing `"clipboard-write"` in `Hello.features` SHALL receive `ClipboardWrite`. Shim requests MUST match the stored inode, MIME type and SHA-256 of the bytes. A missing digest MUST yield an explicit error.

**Verified by**: `clipboard::osc_52_in_a_pane_reaches_the_watching_client`, `clipboard::xclip_in_a_pane_reaches_the_watching_client` and itests UC-07D (`uc_07d.py::a_copy_in_vim_reaches_the_clients_clipboard`).

#### Scenario: OSC 52 from a pane
- **WHEN** clients A (with `"clipboard-write"`) and B (without) watch a pane that prints `ESC ] 52 ; c ; aGk= BEL`
- **THEN** A receives a `ClipboardWrite` with that `pane_id`, `mime` `text/plain;charset=utf-8` and data `hi`, B receives nothing
- **AND** `xclip -selection clipboard -o` in another pane prints `hi`

#### Scenario: An image copied with xclip
- **WHEN** a pane runs `xclip -selection clipboard -t image/png -i < pic.png` while client A watches it
- **THEN** the shim exits 0, A receives the PNG byte for byte, and `wl-paste -t image/png` in another pane prints it

#### Scenario: Only the watching clients
- **WHEN** client C with `"clipboard-write"` watches another pane
- **THEN** C receives nothing

#### Scenario: A delayed shim request after inode reuse
- **WHEN** a shim sends `clipboard-write` with the published file's inode (`copy_id`), MIME type (`mime`) and hex SHA-256 of its content (`sha256`), but another copy has reused that inode
- **THEN** different bytes, even of the same size and type, or a different MIME type with identical bytes cause no delivery to clients and leave the replacement intact (`clipboard::stale_and_legacy_shim_requests_never_forward_the_current_copy`)

#### Scenario: Older shim without a digest
- **WHEN** an older shim sends `clipboard-write` with only the pane and copy IDs
- **THEN** the server returns an error identifying the missing SHA-256, sends nothing to clients and leaves the shared clipboard intact

### Requirement: Copies over the limit are refused
**ID**: clipboard-host-events-copies-over-the-limit-are-refused
A shim copy over the effective clipboard limit SHALL fail with `<tool>: too large: <size>, the clipboard takes at most <limit>` and leave the clipboard as it was; an OSC 52 write over the limit SHALL be dropped with the log line `clipboard: a copy over the limit was dropped`.

**Verified by**: `clipboard::a_copy_over_the_limit_is_refused`.

#### Scenario: xclip over the limit
- **WHEN** the server reads `max_bytes = "1K"` under `[clipboard]` with no flag override and a pane copies 2 KiB with `xclip -selection clipboard -i`
- **THEN** `xclip` exits non-zero with `too large`, no `ClipboardWrite` is sent, and the clipboard holds what it held before
