## Decisions

- **Judge the descriptor, not the path.** A secret file is opened with `O_NOFOLLOW` (and
  non-blocking, so a FIFO cannot hang the open) and `fstat` is taken on that descriptor; the
  text is read from the same descriptor. A path check followed by an open could be swapped in
  between. A link, a non-regular file, a file of another uid and any group or other bit are
  refused. Always strict: no setting relaxes it.
- **Refuse, never fix.** The server does not `chmod` what the user owns. The message gives the
  path, the mode found, the mode wanted and the command, so a loose file or directory is a
  decision of the user (as ssh's `StrictModes`). A directory that is missing is not a fault: it
  is made 0700.
- **Where directories are checked.** At start and in the reload check child, before anything is
  made or bound, so a reload into a bad directory is refused and the old server keeps running.
  The socket's directory is judged once, as the runtime directory when it is that.
- **Shared-directory rule.** A directory is shared when `mode & 0o1002 == 0o1002` (sticky and
  world-writable, like `/tmp`): nobody could be made to trust it, so the socket goes into
  `<dir>/tilr-<uid>/<name>`, a 0700 directory of the user's, which the usual check then judges.
  `tilr` applies the same rule to `--socket` and `$TILR_SOCKET` by looking at the directory on
  disk, so both name the same socket.
- **Scope of the opt-out.** `strict_modes = false` only turns "directory open to other users"
  for the state, runtime and socket directories into a warning. A foreign owner, a link and
  every secret file's mode stay refused.
- **The client.** `tilr` keeps its own strict check of the default runtime directory and does
  not read `server.toml`, so it does not know `strict_modes`. The token that `tilr` itself reads
  for a local server is not checked by it.
