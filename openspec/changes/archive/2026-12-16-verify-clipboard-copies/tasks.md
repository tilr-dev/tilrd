## 1. Match shim copies

- [x] 1.1 Send and verify the inode, MIME type and content digest. Document the host contract and exercise inode reuse and missing SHA-256 in `clipboard::stale_and_legacy_shim_requests_never_forward_the_current_copy`.

## 2. Configure the clipboard limit

- [x] 2.1 Document and apply the 64 MiB default, file setting and command-line override. Verify the advertised default, refused upload and refused pane copy in `crates/tilrd/tests/clipboard.rs`.
