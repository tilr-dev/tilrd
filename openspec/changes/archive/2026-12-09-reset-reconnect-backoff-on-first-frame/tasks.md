## 1. Implementation

- [x] 1.1 Count a loss before the first frame of the pane on a new connection, and a failed replay or subscribe send, as a failed attempt with the shared backoff and counter
- [x] 1.2 Reset the backoff and the counter only on that first frame
- [x] 1.3 Test with a stand-in server that closes on `Subscribe` after a reconnect
- [x] 1.4 README and USE_CASES.md
