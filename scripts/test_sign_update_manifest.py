#!/usr/bin/env python3
"""Exercise signing with a keg-only Homebrew installation and old LibreSSL."""
import base64
import json
import os
from pathlib import Path
import runpy
import shutil
import tempfile
import unittest
from unittest.mock import patch


SCRIPT = Path(__file__).with_name("sign-update-manifest.py")


class SignerTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="tilr-signer-test-")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.previous = Path.cwd()
        os.chdir(self.root)
        self.addCleanup(os.chdir, self.previous)
        self.main = runpy.run_path(str(SCRIPT))["main"]
        self.bin = self.root / "bin"
        self.bin.mkdir()
        self.unsupported = self.bin / "openssl"
        self.unsupported.write_text(
            '#!/bin/sh\nif [ "$1" = version ]; then echo "LibreSSL 3.3.6"; '
            'else echo "unknown option -rawin" >&2; exit 1; fi\n'
        )
        self.unsupported.chmod(0o755)
        seed = bytes.fromhex("302e020100300506032b657004220420") + bytes(32)
        encoded = base64.b64encode(seed).decode()
        self.env = {
            "PATH": str(self.bin),
            "TILR_UPDATE_SIGNING_KEY": f"-----BEGIN PRIVATE KEY-----\n{encoded}\n-----END PRIVATE KEY-----\n",
            "TILR_UPDATE_PUBLIC_KEY": "3b6a27bcceb6a42d62a3a8d02a6f0d73653215771de243a63ac048a18b59da29",
        }
        archive = self.root / "dist/cdn/releases/9.8.7/tilr-9.8.7-linux-x86_64.tar.gz"
        archive.parent.mkdir(parents=True)
        archive.write_bytes(b"release archive")
        (self.root / "dist/cdn/releases/linux-x86_64").mkdir()

    def real_openssl(self):
        real_openssl = os.environ.get("OPENSSL") or shutil.which(
            "openssl", path="/opt/homebrew/opt/openssl@3/bin:/usr/local/opt/openssl@3/bin:/opt/homebrew/bin:/usr/local/bin:" + os.environ["PATH"]
        )
        self.assertIsNotNone(real_openssl)
        return real_openssl

    def test_keg_only_openssl_signs_without_a_brew_bin_symlink(self):
        real_which = shutil.which
        real_openssl = self.real_openssl()
        for prefix in ["/opt/homebrew", "/usr/local"]:
            with self.subTest(prefix=prefix):
                keg = self.root / prefix.lstrip("/") / "opt/openssl@3/bin"
                keg.mkdir(parents=True)
                (keg / "openssl").symlink_to(real_openssl)

                def which(name, path=None):
                    # Keep only this architecture's keg; neither brew bin has a symlink.
                    paths = [str(keg) if p == f"{prefix}/opt/openssl@3/bin"
                             else str(self.root / "absent") for p in (path or "").split(":")]
                    return real_which(name, path=":".join(paths))

                for pointer, channel in [("latest", "stable"), ("beta", "beta")]:
                    with self.subTest(channel=channel), patch.dict(os.environ, self.env, clear=True), patch("sys.platform", "darwin"), patch("sys.argv", [str(SCRIPT), "9.8.7", pointer, "linux-x86_64"]), patch.object(shutil, "which", side_effect=which):
                        self.main()
                    manifest = json.loads((self.root / f"dist/cdn/releases/linux-x86_64/{pointer}.manifest.json").read_text())
                    self.assertEqual(len(bytes.fromhex(manifest["signature"])), 64)
                    self.assertEqual(json.loads(manifest["payload"])["version"], "9.8.7")
                    self.assertEqual(json.loads(manifest["payload"])["channel"], channel)
                (keg / "openssl").unlink()

    def signing_error(self):
        with patch.dict(os.environ, self.env, clear=True), patch("sys.argv", [str(SCRIPT), "9.8.7", "latest", "linux-x86_64"]):
            with self.assertRaises(SystemExit) as error:
                self.main()
        self.assertFalse((self.root / "dist/cdn/releases/linux-x86_64/latest.manifest.json").exists())
        return str(error.exception)

    def test_unreadable_key_reports_key_error(self):
        self.env.update(OPENSSL=self.real_openssl(), TILR_UPDATE_SIGNING_KEY="invalid PEM")
        self.assertRegex(self.signing_error(), r"^signing key cannot be read: .+")

    def test_unsupported_override_reports_binary_and_version(self):
        self.env["OPENSSL"] = str(self.unsupported)
        self.assertEqual(
            self.signing_error(),
            f"{self.unsupported} (LibreSSL 3.3.6) cannot sign Ed25519 update manifests: unknown option -rawin",
        )

    def test_unsupported_raw_signing_reports_binary_and_version(self):
        self.unsupported.write_text(
            '#!/bin/sh\ncase "$1" in\n'
            '  version) echo "LibreSSL stub";;\n'
            '  pkey) exec "$REAL_OPENSSL" "$@";;\n'
            '  pkeyutl) echo "unknown option -rawin" >&2; exit 1;;\n'
            'esac\n'
        )
        self.env.update(OPENSSL=str(self.unsupported), REAL_OPENSSL=self.real_openssl())
        with self.subTest(key="valid"):
            self.assertEqual(
                self.signing_error(),
                f"{self.unsupported} (LibreSSL stub) cannot sign Ed25519 update manifests: unknown option -rawin",
            )
        with self.subTest(key="malformed"):
            self.env["TILR_UPDATE_SIGNING_KEY"] = "invalid PEM"
            self.assertTrue(self.signing_error().startswith(
                f"{self.unsupported} (LibreSSL stub) cannot sign Ed25519 update manifests:"
            ))


if __name__ == "__main__":
    unittest.main()
