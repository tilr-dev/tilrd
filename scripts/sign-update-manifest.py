#!/usr/bin/env python3
"""Prepare signed channel metadata before any CDN uploads."""
import base64
import hashlib
import json
import os
import shutil
from pathlib import Path
import subprocess
import sys
import tempfile


def openssl_error(openssl, error):
    try:
        version = subprocess.check_output([openssl, "version"], stderr=subprocess.STDOUT).decode().strip()
    except (subprocess.CalledProcessError, OSError):
        version = "version unavailable"
    detail = error.stderr.decode(errors="replace").strip() if isinstance(error, subprocess.CalledProcessError) else str(error)
    sys.exit(f"{openssl} ({version}) cannot sign Ed25519 update manifests: {detail}")


def run_openssl(openssl, *args):
    return subprocess.check_output([openssl, *args], stderr=subprocess.PIPE)


def public_key(openssl, key_path):
    return run_openssl(openssl, "pkey", "-in", str(key_path), "-pubout", "-outform", "DER")


def sign(openssl, key_path, message):
    return run_openssl(openssl, "pkeyutl", "-sign", "-rawin", "-inkey", str(key_path), "-in", str(message))


def supports_ed25519(openssl, directory):
    key_path = directory / "probe.pem"
    # DER PKCS#8 Ed25519 test key with a public, all-zero seed.
    seed = bytes.fromhex("302e020100300506032b657004220420") + bytes(32)
    encoded = base64.b64encode(seed).decode()
    key_path.write_text(f"-----BEGIN PRIVATE KEY-----\n{encoded}\n-----END PRIVATE KEY-----\n")
    message = directory / "probe-message"
    message.write_bytes(b"Ed25519 capability probe")
    try:
        public_key(openssl, key_path)
        return len(sign(openssl, key_path, message)) == 64
    except (subprocess.CalledProcessError, OSError):
        return False


def main():
    version, pointer, *platforms = sys.argv[1:]
    channel = {"latest": "stable", "beta": "beta"}[pointer]
    openssl = os.environ.get("OPENSSL") or (shutil.which(
        "openssl", path="/opt/homebrew/opt/openssl@3/bin:/usr/local/opt/openssl@3/bin:/opt/homebrew/bin:/usr/local/bin"
    ) if sys.platform == "darwin" else None) or "openssl"
    key = os.environ.get("TILR_UPDATE_SIGNING_KEY")
    if not key:
        sys.exit("TILR_UPDATE_SIGNING_KEY is not set: provide an Ed25519 PEM private key")
    with tempfile.TemporaryDirectory(prefix="tilr-sign-") as temp:
        key_path = Path(temp) / "key.pem"
        key_path.write_text(key)
        key_path.chmod(0o600)
        try:
            public = public_key(openssl, key_path)
        except subprocess.CalledProcessError as error:
            if supports_ed25519(openssl, key_path.parent):
                detail = error.stderr.decode(errors="replace").strip()
                sys.exit(f"signing key cannot be read: {detail}")
            openssl_error(openssl, error)
        except OSError as error:
            openssl_error(openssl, error)
        expected = os.environ.get("TILR_UPDATE_PUBLIC_KEY", "").lower()
        if len(public) != 44 or public[:12].hex() != "302a300506032b6570032100" or public[12:].hex() != expected:
            sys.exit("signing key does not match TILR_UPDATE_PUBLIC_KEY (hex Ed25519 public key)")
        for platform in platforms:
            name = f"tilr-{version}-{platform}.tar.gz"
            archive = Path("dist/cdn/releases") / version / name
            payload = json.dumps(dict(version=version, channel=channel, platform=platform, archive=name,
                                      sha256=hashlib.sha256(archive.read_bytes()).hexdigest()),
                                 separators=(",", ":"))
            message = Path(temp) / "payload"
            message.write_bytes(payload.encode())
            try:
                signature = sign(openssl, key_path, message)
            except (subprocess.CalledProcessError, OSError) as error:
                openssl_error(openssl, error)
            if len(signature) != 64:
                sys.exit("signing key is not Ed25519")
            target = Path("dist/cdn/releases") / platform / f"{pointer}.manifest.json"
            target.write_text(json.dumps(dict(payload=payload, signature=signature.hex())) + "\n")


if __name__ == "__main__":
    main()
