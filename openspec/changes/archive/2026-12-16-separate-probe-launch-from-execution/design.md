## Reproduction and decision

Hold the successor before its first output and advance the test clock by ten
seconds. A format query waits for startup when opted in, but the resume check
used to report that the successor did not answer. In the atomic replacement
case even the format query lacked the opt-in.

Both child modes now announce startup on stdout and await permission on stdin.
The parent consumes exactly the marker, arms the existing deadline, then
releases the child. Waiting for output and exit remains inside that deadline.
A second hold after admission verifies that a stalled child still times out.
Only fixtures that implement the handshake opt in. Ordinary executables do
not need to understand it.
