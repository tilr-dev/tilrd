## MODIFIED Requirements

### Requirement: Other requests go to the real tools
**ID**: clipboard-host-events-other-requests-go-to-the-real-tools
For empty reads and unsupported requests, the server's `xclip`/`wl-paste`/`wl-copy` MUST hand over to the next tool of the same name on `PATH` that is not itself. If none exists, they MUST fail with `the tilr clipboard is empty and no other <tool> is installed` only for empty reads and `not served by the tilr clipboard and no other <tool> is installed` for unsupported requests. The server serves copies to the clipboard selection.

**Verified by**: `clipboard::a_pasted_image_reaches_a_program_that_reads_the_clipboard` and `clipboard::missing_clipboard_tools_report_why_the_shim_cannot_serve_the_request`.

#### Scenario: Nothing pasted yet
- **WHEN** nothing was pasted and no other `xclip`/`wl-paste` is installed, and a pane runs Claude Code's image check
- **THEN** the check exits non-zero and each shim writes the empty-clipboard diagnostic to its redirected stderr

#### Scenario: The primary selection
- **WHEN** a pane runs `echo hi | xclip -selection primary -i` and no other `xclip` is installed
- **THEN** it exits non-zero with `not served by the tilr clipboard and no other xclip is installed` and no `ClipboardWrite` is sent

#### Scenario: Unsupported requests even when the clipboard is empty
- **WHEN** a pane runs `wl-copy --clear`, `wl-paste --watch` or `wl-paste` with a file argument with an empty clipboard and no other tool of that name installed
- **THEN** it exits non-zero with the unsupported-request diagnostic naming the missing tool
