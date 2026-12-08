## 1. Secret files

- [x] 1.1 Open `token`, `bus-root.key`, `bus-revoked` and `cloud.json` with `O_NOFOLLOW`, judge the opened descriptor, read from it
- [x] 1.2 Refuse a bad token at start and in `tilrd token`; log a bad `cloud.json` once and report it in `tilrd cloud status`; refuse every bus token on a bad key or revocation file
- [x] 1.3 Tests for each file and for the judging of the descriptor

## 2. Directories

- [x] 2.1 Check the state, runtime and socket directories at start and in the reload check; stop setting an existing one to 0700
- [x] 2.2 `strict_modes` in `server.toml`, default true, turning only the directory mode into a warning
- [x] 2.3 Serve a socket in a shared directory at `<dir>/tilr-<uid>/<name>`, in `tilrd` and `tilr`
- [x] 2.4 Tests at start, at reload, with `strict_modes` off and for the shared directory

## 3. Documentation and specs

- [x] 3.1 README (sockets, access token, configuration file, a section on private files and directories) and `USE_CASES.md`
- [x] 3.2 Spec deltas for `daemon-lifecycle`, `access-control`, `bus-acl`, `cloud-tunnels`
