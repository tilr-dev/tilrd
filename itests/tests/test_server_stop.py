"""Run locally with tilrd and tilr-driver on PATH (Linux)."""

import os
import shutil
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

import tt


@unittest.skipUnless(sys.platform == "linux", "requires Linux procfs")
@unittest.skipUnless(shutil.which(tt.SERVER_EXE) and shutil.which(tt.DRIVER_EXE),
                     "requires tilrd and tilr-driver")
class ServerStopTest(unittest.TestCase):
    def test_stop_reaps_daemon_and_ends_pane_and_shell(self):
        with tempfile.TemporaryDirectory() as scratch, patch.object(tt, "TMP", Path(scratch)):
            t = tt.T(Path(scratch))
            daemon = None
            try:
                server = t.server(env={"HOME": scratch, "SHELL": "/bin/sh"})
                daemon = server.popen
                self.assertEqual(tt.proc(daemon.pid).ppid, os.getpid())

                driver = t.driver()
                driver.connect(server)
                pane = driver.create_pane()
                shell_pid = int(driver.value(pane, "$$"))
                pane_process, = server.panes()
                shell = tt.proc(shell_pid)
                self.assertTrue(shell and shell.alive)
                self.assertEqual(shell.ppid, pane_process.pid)
                self.assertTrue(pane_process.alive)

                server.stop()

                for name, pid in (("pane", pane_process.pid), ("shell", shell_pid)):
                    with self.subTest(process=name):
                        process = tt.proc(pid)
                        self.assertFalse(process and process.alive, process)
                # Popen.poll() and wait() would reap the child and hide a zombie here.
                self.assertIsNone(tt.proc(daemon.pid))
            finally:
                t.cleanup()
                if daemon is not None:
                    daemon.wait(timeout=5)
