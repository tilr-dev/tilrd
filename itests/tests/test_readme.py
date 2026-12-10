"""Run the port stand check documented in itests/README.md, as written."""

import re
import shutil
import subprocess
import unittest
from pathlib import Path


ITESTS = Path(__file__).resolve().parents[1]
ROOT = ITESTS.parent


def documented_docker_command(section):
    text = (ITESTS / "README.md").read_text()
    body = text.split(f"## {section}\n", 1)[1].split("\n## ", 1)[0]
    docker = [block for block in re.findall(r"```sh\n(.*?)```", body, re.S)
              if block.startswith("docker run")]
    if len(docker) != 1:
        raise AssertionError(f"expected one docker command in {section!r}, got {len(docker)}")
    return docker[0]


def docker_usable():
    return shutil.which("docker") is not None and subprocess.run(
        ["docker", "info"], capture_output=True, check=False).returncode == 0


class ReadmeTest(unittest.TestCase):
    @unittest.skipUnless(docker_usable(), "requires a running docker")
    def test_port_stand_command_passes_in_its_image(self):
        command = documented_docker_command("Occupied-port stand")
        self.assertIn("--network none", command)
        result = subprocess.run(["sh", "-c", command], cwd=ROOT,
                                capture_output=True, text=True, check=False)
        output = result.stdout + result.stderr
        self.assertEqual(result.returncode, 0, output)
        ran = re.search(r"^Ran (\d+) tests?", output, re.M)
        self.assertIsNotNone(ran, output)
        self.assertGreater(int(ran.group(1)), 0, output)
        self.assertRegex(output, r"test_runner_reproduces_uc033_and_preserves_failure .*\.\.\. ok")


if __name__ == "__main__":
    unittest.main()
