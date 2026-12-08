"""UC-0S1: a sandboxed pane runs real TUIs and enforces its file and network grants."""

import errno
import json
import os
import pwd
import shlex
import socket
from pathlib import Path
from tempfile import TemporaryDirectory

from tt import T, case


def python_probe(operation: str) -> str:
    """Return the operation's errno as the shell status, or zero on success."""
    script = f"import socket, sys\ntry:\n    {operation}\nexcept OSError as error:\n    sys.exit(error.errno or 1)"
    return shlex.join(["/usr/bin/python3", "-c", f"exec({script!r})"])


@case(spec=[
    "pane-sandbox/a-sandboxed-pane-is-a-normal-terminal",
    "pane-sandbox/files-outside-the-grants-cannot-be-read-or-written",
    "pane-sandbox/network-follows-the-profile",
])
def vim_less_and_restrictions_in_a_sandboxed_pane(t: T):
    """UC-0S1: edit and page a file, then compare the sandbox with an unrestricted pane."""
    allowed = t.scratch("allowed")
    outside = t.scratch("outside") / "private.txt"
    outside.write_text("original\n")
    shell = (
        'command = ["/bin/bash", "--noprofile", "--norc", "-i"]\n'
        f"cwd = {json.dumps(str(allowed))}\n"
        '[env]\nPS1 = "$ "\nLESS = ""\nLESSHISTFILE = "-"\n'
    )
    # Profile ownership checks stop at the account's home directory.
    home = pwd.getpwuid(os.geteuid()).pw_dir
    with TemporaryDirectory(prefix="tt-profiles-", dir=home) as directory:
        profiles = Path(directory)
        (profiles / "control.toml").write_text(shell)
        (profiles / "restricted.toml").write_text(
            shell + f'[sandbox]\nread_write = [{json.dumps(str(allowed))}]\nnetwork = "none"\n'
        )
        config = t.scratch("config") / "server.toml"
        config.write_text(f"profiles_dir = {json.dumps(directory)}\n")
        server = t.server("--config", config)
        driver = t.driver()
        driver.connect(server)
        pane = driver.create_pane(profile="restricted")
        control = driver.create_pane(profile="control")

    prompt = r"(?m)^\$ ?$"
    driver.wait_for(pane, prompt)

    driver.line(pane, "vim -n -u NONE -i NONE -N notes.txt")
    driver.wait_for(pane, r'"notes\.txt" \[New\]')
    driver.input(pane, "iedited inside the sandbox\x1b")
    driver.wait_for(pane, r"(?m)^edited inside the sandbox$")
    driver.input(pane, ":wq\r")
    driver.wait_for(pane, prompt)
    t.eq((allowed / "notes.txt").read_text(), "edited inside the sandbox\n", "vim saved the edited file")

    driver.line(pane, "less notes.txt")
    driver.wait_for(pane, r"(?m)^edited inside the sandbox$")
    driver.key(pane, "q")
    driver.wait_for(pane, prompt)

    driver.wait_for(control, prompt)
    allowed_file = allowed / "probe.txt"
    probes = [
        ("write inside the grant", python_probe(f"open({str(allowed_file)!r}, 'a').write('allowed\\n')"), 0),
        ("read outside the grant", python_probe(f"assert open({str(outside)!r}).read() == 'original\\n'"), errno.EACCES),
        ("write outside the grant", python_probe(f"open({str(outside)!r}, 'w').write('changed\\n')"), errno.EACCES),
    ]
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        listener.listen()
        listener.settimeout(5)
        address = listener.getsockname()
        connect = python_probe(f"socket.create_connection({address!r}, 5).close()")
        probes.append(("connect to loopback", connect, errno.EACCES))
        for label, command, status in probes:
            t.eq(driver.run(pane, command), status, f"restricted pane: {label}")
        t.eq(allowed_file.read_text(), "allowed\n", "the sandboxed write reached the allowed file")
        t.eq(outside.read_text(), "original\n", "the denied write left the outside file intact")
        for label, command, _ in probes:
            t.eq(driver.run(control, command), 0, f"control pane: {label}")
        peer, _ = listener.accept()
        peer.close()
    t.eq(allowed_file.read_text(), "allowed\nallowed\n", "both panes wrote the allowed file")
    t.eq(outside.read_text(), "changed\n", "the control write reached the outside file")
