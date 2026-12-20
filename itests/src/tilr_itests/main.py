"""Black-box integration tests of tilrd, the server binary, run natively in Dagger.

Every test runs in its own container, concurrently:

* rust     — each libtest test of the workspace, built with the failpoints feature;
* lint     — clippy -D warnings and rustfmt --check;
* fixture  — building a prepared state (a cached snapshot) and checking its invariants;
* scenario — each case of itests/scenarios/uc_*.py: the real server, the tilr-driver
             client, a fault-injecting proxy, service containers (a fake CDN), in a
             runtime image of a distribution (Ubuntu LTS for now).

The build runs once per source change: the server (plain and with failpoints), the
driver, the test executables and a "next release" — tilrd and tilr of the same source
with another version string — for the update scenarios.
"""

import asyncio
import dataclasses
import datetime
import json
import os
from pathlib import Path
import tempfile
import uuid
from typing import Annotated

import dagger
from dagger import DefaultPath, Doc, Ignore, dag, function, object_type

RUST_IMAGE = "rust:1.99-bookworm"
ZIG_VERSION = "0.15.2"
# Runtime images of the distributions the scenarios run on; one for now.
DISTROS = {"ubuntu": "ubuntu:24.04"}
RUNTIME_APT = ["python3", "procps", "psmisc", "util-linux", "bash", "ca-certificates", "curl",
               "vim", "htop", "less", "iproute2", "lsof", "iptables", "openssh-client", "openssh-server",
               "git", "strace", "zsh", "fish", "openssl"]

# Same paths in every container: test executables bake CARGO_MANIFEST_DIR and
# CARGO_BIN_EXE_* at compile time.
SRC = "/src/tilrd"
TARGET = "/target"
# Version string of the "next release" the update scenarios install.
NEXT_PACKAGE_VERSION = "0.1.1"

# Rust integration tests also execute repository scripts and inspect release config.
SOURCE_IGNORE = ["*", "!Cargo.toml", "!Cargo.lock", "!crates/", "!tests/", "crates/*/target/", "!rustfmt.toml",
                 "!.rustfmt.toml", "!clippy.toml", "!scripts/", "!.github/workflows/ci.yml",
                 "!.github/workflows/release.yml", "!.github/workflows/release-upstream.yml",
                 "!.config/nextest.toml",
                 "!.cargo/config.toml", "!.gitignore",
                 "!AGENTS.md", "!README.md", "!USE_CASES.md", "!vendor/",
                 "!itests/src/tilr_itests/main.py"]
ITESTS_IGNORE = ["sdk/", ".venv/", "results/", "**/__pycache__/", "src/"]

# Runs one test command and writes a single JSON result, so the module reads one file
# per test. The test's exit code never fails the exec: a red test is data, not an error.
# Output goes to a file, not a pipe: daemons a scenario leaves behind would hold a pipe
# open. Everything the test started is killed afterwards.
RUNNER = r'''#!/usr/bin/env python3
import json, os, signal, subprocess, sys, time

def pids():
    return {int(p) for p in os.listdir("/proc") if p.isdigit()}

timeout = int(os.environ.get("TT_TIMEOUT", "600"))
before = pids()
start = time.monotonic()
with open("/tt-log.txt", "wb") as out:
    p = subprocess.Popen(sys.argv[1:], stdout=out, stderr=subprocess.STDOUT, stdin=subprocess.DEVNULL,
                         start_new_session=True)
    try:
        code = p.wait(timeout=timeout)
    except subprocess.TimeoutExpired:
        os.killpg(p.pid, signal.SIGKILL)
        p.wait()
        code = 124
        out.write(f"\n[tt] timeout after {timeout}s\n".encode())
ms = int((time.monotonic() - start) * 1000)
for pid in pids() - before - {os.getpid()}:
    try:
        os.kill(pid, signal.SIGKILL)
    except OSError:
        pass
log = open("/tt-log.txt", "rb").read().decode("utf-8", "replace")
if len(log) > 400_000:
    log = log[:200_000] + "\n[tt] ... log truncated ...\n" + log[-200_000:]
metrics = {}
if os.path.exists("/tt-metrics.json"):
    try:
        metrics = json.load(open("/tt-metrics.json"))
    except ValueError:
        pass
with open("/tt-result.json", "w") as f:
    json.dump({"code": code, "ms": ms, "log": log, "metrics": metrics}, f)
'''

# tt-fresh DIR... -- CMD: run CMD holding the lock of each target dir, after giving every
# source file whose content differs from what that target dir was last built from the
# mtime of now. Cargo decides what to rebuild by mtimes (a source newer than its output,
# a build script's rerun-if-changed file newer than its last run), and the target dirs
# are cache volumes shared by every checkout and run: a source tree whose files are
# older than the last build of another tree (another commit, worktree or run) would be
# taken as built and tested as the other tree, down to code generated from another
# tilr.proto. The digests of the tree a target dir was last given are in
# DIR/.tt-sources.json. Invalidate the records before CMD can change any artifacts,
# and publish them only after success: a failed or interrupted multi-target build
# may leave any target partially built, or never reach the next-release target.
FRESH = r'''#!/usr/bin/env python3
import fcntl, hashlib, json, os, subprocess, sys
split = sys.argv.index("--")
dirs, argv = sys.argv[1:split], sys.argv[split + 1:]

def digests():
    out = {}
    for root, subdirs, files in os.walk("."):
        subdirs[:] = [d for d in subdirs if d not in ("target", ".git")]
        for name in files:
            path = os.path.join(root, name)[2:]
            with open(path, "rb") as f:
                out[path] = hashlib.sha256(f.read()).hexdigest()
    return out

now = digests()
locks = []
for d in sorted(dirs):
    os.makedirs(d, exist_ok=True)
    lock = open(f"{d}/.tt-fresh.lock", "w")
    fcntl.flock(lock, fcntl.LOCK_EX)
    locks.append(lock)
    try:
        with open(f"{d}/.tt-sources.json") as f:
            before = json.load(f)
    except (OSError, ValueError):
        before = {}
    changed = [p for p, digest in now.items() if before.get(p) != digest]
    for path in changed:
        os.utime(path)
    print(f"[tt-fresh] {d}: {len(changed)} of {len(now)} source files changed since its last build",
          file=sys.stderr, flush=True)
    try:
        os.unlink(f"{d}/.tt-sources.json")
    except FileNotFoundError:
        pass
code = subprocess.run(argv).returncode
if code:
    sys.exit(code)
for d in sorted(dirs):
    with open(f"{d}/.tt-sources.json.tmp", "w") as f:
        json.dump(now, f)
    os.replace(f"{d}/.tt-sources.json.tmp", f"{d}/.tt-sources.json")
'''

# Builds everything once: the server and the driver, the test executables (with
# failpoints) and their test names, and the next release from another target dir so
# that switching version strings never rebuilds the main one.
BUILD = r'''#!/usr/bin/env python3
import json, os, shutil, subprocess
out = "/out"
for d in ("tests", "bin", "examples", "rust-target"):
    os.makedirs(f"{out}/{d}")
# build.rs watches .git/logs/HEAD; without it the build script reruns on every cargo call.
os.makedirs(".git/logs", exist_ok=True)
if not os.path.exists(".git/logs/HEAD"):
    open(".git/logs/HEAD", "w").close()
    os.utime(".git/logs/HEAD", (0, 0))

def cargo(*args, env=None, **kw):
    return subprocess.run(["cargo", *args], check=True, env=dict(os.environ, **(env or {})), **kw)

cargo("build", "--locked", "-p", "tilrd", "-p", "tilr")
shutil.copy2("/target/debug/tilrd", f"{out}/bin/tilrd")
shutil.copy2("/target/debug/tilr", f"{out}/bin/tilr")
# The driver plays a real client, which is an optimized build: a debug one hashes, decodes
# and writes files at ~30 MB/s, and what it is slow to read queues in its receive buffer.
cargo("build", "--locked", "--release", "-p", "tilr-driver")
shutil.copy2("/target/release/tilr-driver", f"{out}/bin/tilr-driver")

p = cargo("test", "--no-run", "--locked", "--workspace", "--features", "tilrd/failpoints",
          "--message-format=json-render-diagnostics", stdout=subprocess.PIPE, text=True)
suites = []
for line in p.stdout.splitlines():
    if not line.startswith("{"):
        continue
    m = json.loads(line)
    if m.get("reason") == "build-script-executed":
        # Tests bake OUT_DIR into their executable and read Cargo's saved stdout
        # beside it. Snapshot only this test build's results, including cached ones,
        # before the next build can change the shared target cache.
        # Cargo 1.100's build-dir layout keeps it in run/stdout, older Cargo in output.
        build = os.path.dirname(m["out_dir"])
        output = next(p for p in (f"{build}/run/stdout", f"{build}/output") if os.path.exists(p))
        dest = f"{out}/rust-target/{os.path.relpath(output, '/target')}"
        os.makedirs(os.path.dirname(dest), exist_ok=True)
        shutil.copy2(output, dest)
        continue
    if m.get("reason") != "compiler-artifact" or not m.get("executable") or not m["profile"]["test"]:
        continue
    package = os.path.basename(os.path.dirname(m["manifest_path"]))
    kind = m["target"]["kind"][0]
    suite = f"{package}/{kind}" if kind in ("lib", "bin") else f"{package}/{m['target']['name']}"
    exe = f"{out}/tests/{suite.replace('/', '__')}"
    shutil.copy2(m["executable"], exe)
    listed = subprocess.run([exe, "--list", "--format", "terse"], stdout=subprocess.PIPE, check=True, text=True)
    names = [l[: -len(": test")] for l in listed.stdout.splitlines() if l.endswith(": test")]
    suites.append({"suite": suite, "exe": exe, "manifest_dir": os.path.dirname(m["manifest_path"]), "tests": names})
# What CARGO_BIN_EXE_tilrd of the tests points at: the failpoints build; and the tilr
# next to it, which crates/tilr/tests run and which starts that tilrd.
shutil.copy2("/target/debug/tilrd", f"{out}/bin/tilrd-failpoints")
shutil.copy2("/target/debug/tilr", f"{out}/bin/tilr-tests")

# This is a standalone executable, so the test-harness artifact loop skips it.
cargo("build", "--locked", "-p", "tilr-bus", "--example", "test_runtime")
shutil.copy2("/target/debug/examples/test_runtime", f"{out}/examples/test_runtime")

cargo("build", "--locked", "-p", "tilrd", "-p", "tilr",
      env={"CARGO_TARGET_DIR": "/target-next", "TILR_BUILD_VERSION": os.environ["TT_NEXT_PACKAGE_VERSION"]})
shutil.copy2("/target-next/debug/tilrd", f"{out}/bin/tilrd-next")
shutil.copy2("/target-next/debug/tilr", f"{out}/bin/tilr-next")

def version(exe):
    words = subprocess.run([exe, "--version"], stdout=subprocess.PIPE, check=True, text=True).stdout.split()
    return words[1], words[2].strip("()")

current, platform = version(f"{out}/bin/tilrd")
nxt, _ = version(f"{out}/bin/tilrd-next")
with open(f"{out}/manifest.json", "w") as f:
    json.dump({"suites": suites, "version": current, "next_version": nxt, "platform": platform}, f, indent=1)
'''

# Lays out a CDN as crates/tilrd/src/update.rs and the installer read it, offering the
# next release (tilrd and tilr in one archive), as scripts/release.sh publishes it.
CDN = r'''#!/usr/bin/env python3
import hashlib, json, os, tarfile
m = json.load(open("/build/manifest.json"))
version, platform = m["next_version"], m["platform"]
os.makedirs(f"/cdn/releases/{platform}", exist_ok=True)
os.makedirs(f"/cdn/releases/{version}", exist_ok=True)
name = f"tilr-{version}-{platform}.tar.gz"
with tarfile.open(f"/cdn/releases/{version}/{name}", "w:gz") as tar:
    for member, exe in (("tilrd", "tilrd-next"), ("tilr", "tilr-next")):
        info = tar.gettarinfo(f"/build/bin/{exe}", arcname=member)
        info.mode, info.uid, info.gid, info.uname, info.gname = 0o755, 0, 0, "root", "root"
        with open(f"/build/bin/{exe}", "rb") as f:
            tar.addfile(info, f)
digest = hashlib.sha256(open(f"/cdn/releases/{version}/{name}", "rb").read()).hexdigest()
open(f"/cdn/releases/{version}/{name}.sha256", "w").write(f"{digest}  {name}\n")
open(f"/cdn/releases/{platform}/latest", "w").write(version + "\n")
from sign_manifest import write_manifest
write_manifest("/cdn", platform, version)
'''

# A TCP echo service on port 7007, a thread per connection: the far end of a pane's
# outbound connection that must outlive a reload of the server.
ECHO = r'''#!/usr/bin/env python3
import socket, threading
def serve(conn):
    with conn:
        while data := conn.recv(65536):
            conn.sendall(data)
srv = socket.create_server(("0.0.0.0", 7007), reuse_port=True)
while True:
    conn, _ = srv.accept()
    threading.Thread(target=serve, args=(conn,), daemon=True).start()
'''

# A deterministic interactive shell in the panes: plain prompt, no history file.
BASHRC = """PS1='$ '
PS2='> '
HISTFILE=/dev/null
unset PROMPT_COMMAND
"""


@dataclasses.dataclass
class Result:
    id: str
    kind: str
    status: str  # PASS | FAIL | BLOCKED
    ms: int = 0
    log: str = ""
    metrics: dict = dataclasses.field(default_factory=dict)


@object_type
class TilrItests:
    source: Annotated[dagger.Directory, Doc("tilrd checkout (the workspace root)"), DefaultPath("/"),
                      Ignore(SOURCE_IGNORE)]
    itests: Annotated[dagger.Directory, Doc("tt helper, fixtures and scenarios"), DefaultPath("/itests"),
                      Ignore(ITESTS_IGNORE)]
    installer: Annotated[dagger.File, Doc("the installer tilr.sh serves"), DefaultPath("/scripts/install.sh")]
    commit: Annotated[str, Doc("commit baked into the version string (TILR_BUILD_COMMIT)")] = "itest"
    distro: Annotated[str, Doc(f"runtime image of the scenarios: {', '.join(DISTROS)}")] = "ubuntu"

    # ---------------------------------------------------------------- containers

    def _rust(self, target_cache: str, source: dagger.Directory | None = None) -> dagger.Container:
        return (
            dag.container()
            .from_(RUST_IMAGE)
            .with_exec(["sh", "-c", "apt-get update -qq && DEBIAN_FRONTEND=noninteractive apt-get install -y -qq "
                        "--no-install-recommends protobuf-compiler git xz-utils ca-certificates curl procps python3 "
                        ">/dev/null"])
            .with_exec(["sh", "-c", f"curl -fsSL https://ziglang.org/download/{ZIG_VERSION}/zig-$(uname -m)-linux-"
                        f"{ZIG_VERSION}.tar.xz | tar -xJ -C /opt && ln -s /opt/zig-$(uname -m)-linux-{ZIG_VERSION}/zig "
                        "/usr/local/bin/zig"])
            .with_exec(["rustup", "component", "add", "clippy", "rustfmt"])
            # The whole CARGO_HOME, so cargo's package-cache lock is shared by concurrent containers.
            .with_mounted_cache("/cargo-home", dag.cache_volume("tt-cargo-home"))
            .with_env_variable("CARGO_HOME", "/cargo-home")
            .with_mounted_cache(TARGET, dag.cache_volume(target_cache))
            .with_env_variable("CARGO_TARGET_DIR", TARGET)
            .with_env_variable("CARGO_TERM_COLOR", "never")
            .with_env_variable("TILR_BUILD_COMMIT", self.commit)
            .with_new_file("/usr/local/bin/tt-fresh", FRESH, permissions=0o755)
            .with_directory(SRC, source or self.source)
            .with_workdir(SRC)
        )

    @function
    async def wf_green(self, tree: dagger.Directory) -> str:
        """Check the complete wf-green export, including SDKs and files outside SOURCE_IGNORE."""
        # Match the checked Linux x86_64 archives in the CI deny and secrets jobs.
        deny = dag.http(
            "https://github.com/EmbarkStudios/cargo-deny/releases/download/0.20.2/"
            "cargo-deny-0.20.2-x86_64-unknown-linux-musl.tar.gz",
            checksum="sha256:9f12ed4c49936e09b48bf862b595cde2fe64fcbd9d74dfacac6131ca824c8d5f",
        )
        gitleaks = dag.http(
            "https://github.com/gitleaks/gitleaks/releases/download/v8.30.1/gitleaks_8.30.1_linux_x64.tar.gz",
            checksum="sha256:551f6fc83ea457d62a0d98237cbad105af8d557003051f41f3e7ca7b3f2470eb",
        )
        return await (
            tree.directory("scripts")
            .docker_build(dockerfile="linux.Dockerfile", platform=dagger.Platform("linux/amd64"))
            .with_exec(["rustup", "toolchain", "install", "stable", "--profile", "minimal",
                        "--component", "rustfmt,clippy"])
            .with_exec(["rustup", "toolchain", "install", "1.99", "--profile", "minimal"])
            .with_exec(["rustup", "default", "stable"])
            .with_exec(["/usr/local/lib/tilr/install-tools.sh", "/usr/local/bin", "deno", "uv", "protoc"])
            .with_file("/tmp/deny.tgz", deny)
            .with_exec(["tar", "-xzf", "/tmp/deny.tgz", "-C", "/usr/local/bin", "--strip-components=1",
                        "cargo-deny-0.20.2-x86_64-unknown-linux-musl/cargo-deny"])
            .with_file("/tmp/gitleaks.tgz", gitleaks)
            .with_exec(["tar", "-xzf", "/tmp/gitleaks.tgz", "-C", "/usr/local/bin", "gitleaks"])
            .with_env_variable("CARGO_PROFILE_DEV_DEBUG", "line-tables-only")
            .with_directory("/src", tree, owner="1000:1000")
            # Run tests and fetch current advisories even on a repeated export.
            .with_env_variable("WF_GREEN_RUN", str(uuid.uuid4()))
            .with_exec(["scripts/wf-green.sh"], use_entrypoint=True)
            .stdout()
        )

    @function
    def runtime(self) -> dagger.Container:
        """Runtime image of the scenarios and the Rust tests, with the result runner."""
        if self.distro not in DISTROS:
            raise ValueError(f"unknown distro {self.distro}; known: {', '.join(DISTROS)}")
        return (
            dag.container()
            .from_(DISTROS[self.distro])
            .with_exec(["sh", "-c", "apt-get update -qq && DEBIAN_FRONTEND=noninteractive apt-get install -y -qq "
                        f"--no-install-recommends {' '.join(RUNTIME_APT)} >/dev/null"])
            .with_new_file("/root/.bashrc", BASHRC)
            .with_new_file("/root/.bash_profile", ". ~/.bashrc\n")
            .with_env_variable("LANG", "C.UTF-8")
            .with_new_file("/usr/local/bin/tt-run", RUNNER, permissions=0o755)
        )

    @function
    def build(self) -> dagger.Directory:
        """bin/ (tilrd, tilr, tilrd-failpoints, tilr-tests, tilrd-next, tilr-next, tilr-driver), tests/,
        examples/test_runtime, rust-target/ (build-script stdout) and manifest.json (test suites, versions, platform)."""
        return (
            self._rust("tt-target")
            .with_mounted_cache("/target-next", dag.cache_volume("tt-target-next"))
            .with_env_variable("TT_NEXT_PACKAGE_VERSION", NEXT_PACKAGE_VERSION)
            .with_new_file("/usr/local/bin/tt-build", BUILD, permissions=0o755)
            .with_exec(["tt-fresh", TARGET, "/target-next", "--", "tt-build"])
            .directory("/out")
        )

    @function
    def server(self) -> dagger.File:
        """The tilrd binary (Linux, debug, no failpoints)."""
        return self.build().file("bin/tilrd")

    @function
    def driver(self) -> dagger.File:
        """The tilr-driver binary."""
        return self.build().file("bin/tilr-driver")

    def _with_binaries(self, ctr: dagger.Container) -> dagger.Container:
        out = self.build()
        return (ctr.with_file("/usr/local/bin/tilrd", out.file("bin/tilrd"))
                .with_file("/usr/local/bin/tilr", out.file("bin/tilr"))
                .with_file("/usr/local/bin/tilr-driver", out.file("bin/tilr-driver"))
                .with_file("/opt/tt/tilrd-next", out.file("bin/tilrd-next"))
                .with_file("/opt/tt/tilr-next", out.file("bin/tilr-next"))
                .with_file("/opt/tt/manifest.json", out.file("manifest.json")))

    async def _run(self, sem: asyncio.Semaphore, ctr: dagger.Container, argv: list[str],
                   rid: str, kind: str, net_admin: bool = False) -> Result:
        async with sem:
            try:
                raw = await (ctr.with_exec(["tt-run", *argv], insecure_root_capabilities=net_admin)
                             .file("/tt-result.json").contents())
            except dagger.ExecError as e:
                return Result(rid, kind, "FAIL", 0, f"[tt] runner failed:\n{e.stdout}\n{e.stderr}")
            except dagger.QueryError as e:
                return Result(rid, kind, "FAIL", 0, f"[tt] {e}")
        r = json.loads(raw)
        status = "PASS" if r["code"] == 0 else "BLOCKED" if kind == "scenario" and r["code"] == 77 else "FAIL"
        return Result(rid, kind, status, r["ms"], r["log"], r.get("metrics") or {})

    # ---------------------------------------------------------------- rust, lint

    async def _rust_tests(self, sem, run_id: str, filter: str, repeat: int = 1) -> list[Result]:
        out = self.build()
        manifest = json.loads(await out.file("manifest.json").contents())
        toolchain = dag.container().from_(RUST_IMAGE)
        test_runtime = out.file("examples/test_runtime")
        base = (
            self.runtime()
            # The release-key regression compiles build.rs into a native executable.
            .with_exec(["sh", "-c", "apt-get update -qq && DEBIAN_FRONTEND=noninteractive apt-get install -y -qq "
                        "--no-install-recommends gcc libc6-dev >/dev/null"])
            .with_directory("/usr/local/rustup", toolchain.directory("/usr/local/rustup"))
            .with_directory("/usr/local/cargo/bin", toolchain.directory("/usr/local/cargo/bin"))
            .with_env_variable("RUSTUP_HOME", "/usr/local/rustup")
            .with_env_variable("PATH", "/usr/local/cargo/bin:$PATH", expand=True)
            .with_directory(SRC, self.source)
            .with_directory("/out/tests", out.directory("tests"))
            .with_directory(TARGET, out.directory("rust-target"))
            # The bus tests search above their harness; tilrd tests search beside the daemon.
            .with_file("/out/examples/test_runtime", test_runtime)
            .with_file(f"{TARGET}/debug/examples/test_runtime", test_runtime)
            .with_file(f"{TARGET}/debug/tilrd", out.file("bin/tilrd-failpoints"))
            .with_file(f"{TARGET}/debug/tilr", out.file("bin/tilr-tests"))
        )
        jobs = []
        for s in manifest["suites"]:
            for name in s["tests"]:
                rid = f"rust:{s['suite']}::{name}"
                if filter and filter not in rid:
                    continue
                for k in range(1, repeat + 1):
                    ctr = base.with_workdir(s["manifest_dir"]).with_env_variable("TT_RUN", f"{run_id}-{k}")
                    jobs.append(self._run(sem, ctr, [s["exe"], "--exact", name, "--test-threads=1"],
                                          rid + (f"#{k}" if repeat > 1 else ""), "rust"))
        return list(await asyncio.gather(*jobs))

    async def _lint(self, sem, run_id: str, filter: str) -> list[Result]:
        checks = [
            ("lint:clippy", "tt-target-clippy", ["cargo", "clippy", "--locked", "--workspace", "--all-targets",
                                                 "--features", "tilrd/failpoints", "--", "-D", "warnings"]),
            ("lint:fmt", "tt-target-fmt", ["cargo", "fmt", "--all", "--check"]),
        ]
        jobs = []
        for rid, cache, argv in checks:
            if filter and filter not in rid:
                continue
            ctr = (self._rust(cache)
                   .with_new_file("/usr/local/bin/tt-run", RUNNER, permissions=0o755)
                   .with_env_variable("TT_RUN", run_id))
            jobs.append(self._run(sem, ctr, ["tt-fresh", TARGET, "--", *argv], rid, "lint"))
        return list(await asyncio.gather(*jobs))

    # ---------------------------------------------------------------- fixtures

    def _tt(self, ctr: dagger.Container, *modules: str) -> dagger.Container:
        """Mount the helper and only the given modules: unrelated edits keep the caches."""
        ctr = ctr.with_directory("/itests/tt", self.itests.directory("tt"))
        for m in modules:
            path = m.replace(".", "/") + ".py"
            ctr = ctr.with_file(f"/itests/{path}", self.itests.file(path))
        return (ctr.with_env_variable("PYTHONPATH", "/itests")
                .with_env_variable("PYTHONDONTWRITEBYTECODE", "1")
                .with_env_variable("TT_BACKEND", "dagger")
                .with_env_variable("TT_DISTRO", self.distro)
                .with_env_variable("HOME", "/root")
                .with_workdir("/fx"))

    async def _registry(self) -> dict:
        ctr = (self.runtime().with_directory("/itests", self.itests)
               .with_env_variable("PYTHONPATH", "/itests").with_env_variable("PYTHONDONTWRITEBYTECODE", "1"))
        return json.loads(await ctr.with_exec(["python3", "-m", "tt", "list"]).stdout())

    def _fixture_builder(self, registry: dict):
        """name -> Task[Directory]; each fixture is built once per test run."""
        tasks: dict[str, asyncio.Task] = {}
        fixtures = registry["fixtures"]

        async def build(name: str) -> dagger.Directory:
            spec = fixtures[name]
            fx = dag.directory()
            for parent in spec["requires"]:
                fx = fx.with_directory(".", await get(parent))
            ctr = self._tt(self.runtime(), spec["module"])
            if spec["tilr"]:
                ctr = self._with_binaries(ctr)
            ctr = ctr.with_directory("/fx", fx).with_exec(
                ["python3", "-m", "tt", "fixture", f"{spec['module']}:{name}"])
            await ctr.sync()
            return ctr.directory("/fx")

        def get(name: str) -> asyncio.Task:
            if name not in tasks:
                tasks[name] = asyncio.ensure_future(build(name))
            return tasks[name]

        return get

    async def _fixture_results(self, get, registry: dict, names) -> list[Result]:
        out = []
        for name in names:
            try:
                await get(name)
                out.append(Result(f"fixture:{name}", "fixture", "PASS"))
            except dagger.ExecError as e:
                failed_parent = any(_failed(get, p) for p in registry["fixtures"][name]["requires"])
                if failed_parent:
                    out.append(Result(f"fixture:{name}", "fixture", "BLOCKED", 0, "a required fixture failed"))
                else:
                    out.append(Result(f"fixture:{name}", "fixture", "FAIL", 0, f"{e.stdout}\n{e.stderr}"))
            except Exception as e:
                out.append(Result(f"fixture:{name}", "fixture", "BLOCKED", 0, _error_text(e)))
        return out

    # ---------------------------------------------------------------- services

    def _service(self, name: str, owner: str) -> tuple[dagger.Service, str]:
        """A service container a case asks for by name, and the URL it is reached at.
        `owner` makes a stateful service (the proxy) the case's own: Dagger shares
        services whose definitions are equal."""
        if name == "proxy":
            svc = (self._tt(self.runtime())
                   .with_env_variable("TT_OWNER", owner)
                   .with_exposed_port(9000)
                   .with_exposed_port(9001)
                   .as_service(args=["python3", "-m", "tt.proxy", "--listen", "0.0.0.0:9000",
                                     "--control", "0.0.0.0:9001"]))
            return svc, "tcp://proxy:9000"
        if name == "cdn":
            out = self.build()
            cdn = (self.runtime()
                   .with_directory("/build", out)
                   .with_file("/usr/local/bin/sign_manifest.py", self.itests.file("tt/manifest.py"))
                   .with_new_file("/usr/local/bin/tt-cdn", CDN, permissions=0o755)
                   .with_exec(["tt-cdn"])
                   .directory("/cdn"))
            svc = (self.runtime()
                   .with_directory("/cdn", cdn)
                   .with_exposed_port(8080)
                   .as_service(args=["python3", "-m", "http.server", "8080", "--directory", "/cdn"]))
            return svc, "http://cdn:8080"
        if name == "echo":
            svc = (self.runtime()
                   .with_new_file("/usr/local/bin/tt-echo", ECHO, permissions=0o755)
                   .with_exposed_port(7007)
                   .as_service(args=["tt-echo"]))
            return svc, "tcp://echo:7007"
        raise ValueError(f"unknown service {name}")

    def _host(self, owner: str, services: dict[str, dagger.Service]) -> dagger.Service:
        """A container of its own a case drives (tt/host.py): the binaries, root with
        NET_ADMIN for netem and iptables on its own interface, the case's services bound
        (the same instances: Dagger runs equal services once)."""
        ctr = self._with_binaries(self._tt(self.runtime()))
        for name, svc in services.items():
            ctr = ctr.with_service_binding(name, svc)
        return (ctr.with_env_variable("TT_OWNER", owner)
                .with_exposed_port(7000)
                .as_service(args=["python3", "-m", "tt.host", "--port", "7000"], insecure_root_capabilities=True))

    # --------------------------------------------------------------- scenarios

    async def _scenarios(self, sem, run_id: str, filter: str, registry: dict, repeat: int = 1,
                         occupy_port_for: str = "") -> list[Result]:
        get = self._fixture_builder(registry)
        cases = [c for c in registry["cases"] if not filter or filter in f"scenario:{c['id']}"]
        needed: set[str] = set()

        def closure(n):
            if n and n not in needed:
                needed.add(n)
                for p in registry["fixtures"][n]["requires"]:
                    closure(p)

        for c in cases:
            closure(c["fixture"])

        async def one(c, k: int) -> Result:
            rid = f"scenario:{c['id']}" + (f"#{k}" if repeat > 1 else "")
            fx = dag.directory()
            if c["fixture"]:
                try:
                    fx = await get(c["fixture"])
                except Exception:
                    return Result(rid, "scenario", "BLOCKED", 0, f"fixture {c['fixture']} failed to build")
            ctr = (self._with_binaries(self._tt(self.runtime(), c["module"]))
                   .with_file("/opt/tt/install.sh", self.installer)
                   .with_directory("/fx", fx)
                   .with_env_variable("TT_RUN", f"{run_id}-{k}")
                   .with_env_variable("TT_TIMEOUT", str(c["timeout"])))
            if c["id"] == occupy_port_for:
                ctr = ctr.with_env_variable("TT_OCCUPY_PORT_FOR", occupy_port_for)
            owner = f"{run_id}-{k}-{c['id']}"
            services = {}
            for name in c["services"]:
                svc, url = self._service(name, owner)
                services[name] = svc
                ctr = (ctr.with_service_binding(name, svc)
                       .with_env_variable(f"TT_SERVICE_{name.upper()}", url))
            for name in c.get("hosts", []):
                ctr = (ctr.with_service_binding(name, self._host(f"{owner}-{name}", services))
                       .with_env_variable(f"TT_HOST_{name.upper()}", f"{name}:7000"))
            net_admin = bool(c.get("net_admin"))
            if net_admin:
                ctr = ctr.with_env_variable("TT_NET_ADMIN", "1")
            return await self._run(sem, ctr, ["python3", "-m", "tt", "case", c["id"]], rid, "scenario", net_admin)

        results = list(await asyncio.gather(*(one(c, k) for c in cases for k in range(1, repeat + 1))))
        return await self._fixture_results(get, registry, sorted(needed)) + results

    # -------------------------------------------------------------------- API

    @function
    async def fixtures(self) -> str:
        """Fixture graph: name, tier, number of cases, parents and module."""
        reg = await self._registry()
        users: dict[str, int] = {}
        for c in reg["cases"]:
            users[c["fixture"]] = users.get(c["fixture"], 0) + 1
        lines = [f"{'FIXTURE':24} {'TIER':6} {'CASES':>5}  REQUIRES (MODULE)"]
        for name, f in sorted(reg["fixtures"].items()):
            lines.append(f"{name:24} {'tilr' if f['tilr'] else 'source':6} {users.get(name, 0):>5}  "
                         f"{', '.join(f['requires']) or '-'} ({f['module']})")
        return "\n".join(lines) + "\n"

    @function
    async def fixture(self, name: Annotated[str, Doc("fixture name")]) -> dagger.Directory:
        """One fixture snapshot (its /fx directory), for inspection with export."""
        return await self._fixture_builder(await self._registry())(name)

    @function(cache="never")
    async def test(
        self,
        only: Annotated[str, Doc("comma list of: rust, lint, scenarios (default: all)")] = "",
        filter: Annotated[str, Doc("substring of a test id, e.g. uc_040 or reload")] = "",
        jobs: Annotated[int, Doc("tests running at once")] = 16,
        cached: Annotated[bool, Doc("reuse results of tests whose inputs did not change")] = False,
        occupy_port_for: Annotated[str, Doc("hold 127.0.0.1:7890 before this exact scenario id")] = "",
        repeat: Annotated[int, Doc("run every scenario and Rust test this many times (flakiness hunt)")] = 1,
    ) -> dagger.Directory:
        """Run the tests concurrently; returns report.json, junit.xml, summary.txt, status and logs/."""
        kinds = {k.strip() for k in only.split(",") if k.strip()} or {"rust", "lint", "scenarios"}
        unknown = kinds - {"rust", "lint", "scenarios"}
        if unknown:
            raise ValueError(f"unknown --only value: {', '.join(sorted(unknown))}")
        registry = await self._registry() if occupy_port_for and "scenarios" in kinds else None
        if occupy_port_for and (registry is None or not any(
            c["id"] == occupy_port_for and (not filter or filter in f"scenario:{c['id']}")
            for c in registry["cases"]
        )):
            raise ValueError("--occupy-port-for must name an exact scenario selected by --only and --filter")
        run_id = "cached" if cached else uuid.uuid4().hex
        sem = asyncio.Semaphore(max(1, jobs))
        started = datetime.datetime.now(datetime.timezone.utc)
        groups = []
        if "rust" in kinds:
            groups.append(self._rust_tests(sem, run_id, filter, max(1, repeat)))
        if "lint" in kinds:
            groups.append(self._lint(sem, run_id, filter))
        if "scenarios" in kinds:
            async def scenarios():
                return await self._scenarios(sem, run_id, filter, registry or await self._registry(),
                                             max(1, repeat), occupy_port_for)
            groups.append(scenarios())
        results: list[Result] = []
        for chunk in await asyncio.gather(*groups, return_exceptions=True):
            if isinstance(chunk, BaseException):
                results.append(Result(f"setup:{type(chunk).__name__}", "setup", "FAIL", 0, _error_text(chunk)))
            else:
                results.extend(chunk)
        return await _report(results, started)


def _failed(get, name: str) -> bool:
    task = get(name)
    return task.done() and task.exception() is not None


def _error_text(e: BaseException) -> str:
    if isinstance(e, dagger.ExecError):
        return f"{e}\n--- stdout\n{e.stdout}\n--- stderr\n{e.stderr}"
    return f"{type(e).__name__}: {e}"


def _safe(rid: str) -> str:
    return "".join(ch if ch.isalnum() or ch in "-_." else "_" for ch in rid)


async def _report(results: list[Result], started: datetime.datetime) -> dagger.Directory:
    from xml.sax.saxutils import escape, quoteattr

    results.sort(key=lambda r: (r.status == "PASS", r.id))
    counts = {s: sum(r.status == s for r in results) for s in ("PASS", "FAIL", "BLOCKED")}
    elapsed = (datetime.datetime.now(datetime.timezone.utc) - started).total_seconds()
    files = {f"logs/{_safe(r.id)}.log": r.log for r in results}
    report = {"started": started.isoformat(), "seconds": round(elapsed, 1), "counts": counts,
              "tests": [{"id": r.id, "kind": r.kind, "status": r.status, "ms": r.ms, "metrics": r.metrics,
                         "log": f"logs/{_safe(r.id)}.log"} for r in results]}
    lines = []
    for r in results:
        if r.status != "PASS":
            tail = "\n".join("      " + l for l in r.log.strip().splitlines()[-15:])
            lines.append(f"{r.status:7} {r.id}  ({r.ms / 1000:.1f}s)\n{tail}")
    measured = [r for r in results if r.metrics]
    if measured:
        lines.append("")
        lines.append("metrics:")
        for r in sorted(measured, key=lambda r: r.id):
            lines.append(f"  {r.id}: " + ", ".join(f"{k}={v}" for k, v in r.metrics.items()))
    by_kind: dict[str, list[int]] = {}
    for r in results:
        k = by_kind.setdefault(r.kind, [0, 0])
        k[0 if r.status == "PASS" else 1] += 1
    slowest = sorted(results, key=lambda r: -r.ms)[:5]
    lines.append("")
    lines.append("slowest: " + ", ".join(f"{r.id} {r.ms / 1000:.1f}s" for r in slowest))
    lines.append("  ".join(f"{k}: {p}/{p + f}" for k, (p, f) in sorted(by_kind.items())))
    lines.append(f"TOTAL {len(results)}: {counts['PASS']} passed, {counts['FAIL']} failed, "
                 f"{counts['BLOCKED']} blocked in {elapsed:.0f}s")
    suites: dict[str, list[tuple[str, Result]]] = {}
    for r in sorted(results, key=lambda r: r.id):
        if r.kind == "rust":
            suite, _, name = r.id[len("rust:"):].partition("::")
            suite = f"rust {suite}"
        elif r.kind == "scenario":
            module, _, name = r.id[len("scenario:"):].partition(":")
            suite = f"scenario {module}"
        else:
            suite, name = r.kind, r.id.split(":", 1)[-1]
        suites.setdefault(suite, []).append((name, r))
    junit = ['<?xml version="1.0" encoding="UTF-8"?>',
             f'<testsuites name="tilr-itests" tests="{len(results)}" failures="{counts["FAIL"]}" '
             f'errors="{counts["BLOCKED"]}" time="{elapsed:.1f}">']
    for suite, members in sorted(suites.items()):
        fails = sum(r.status == "FAIL" for _, r in members)
        errors = sum(r.status == "BLOCKED" for _, r in members)
        seconds = sum(r.ms for _, r in members) / 1000
        junit.append(f'  <testsuite name={quoteattr(suite)} tests="{len(members)}" failures="{fails}" '
                     f'errors="{errors}" time="{seconds:.3f}">')
        for name, r in members:
            junit.append(f'    <testcase classname={quoteattr(suite)} name={quoteattr(name)} time="{r.ms / 1000:.3f}">')
            if r.status == "FAIL":
                junit.append(f'      <failure message="failed">{escape(r.log[-20000:])}</failure>')
            elif r.status == "BLOCKED":
                junit.append(f'      <error message="blocked">{escape(r.log[-20000:])}</error>')
            else:
                junit.append(f'      <system-out>{escape(r.log[-4000:])}</system-out>')
            junit.append("    </testcase>")
        junit.append("  </testsuite>")
    junit.append("</testsuites>")
    files.update({"report.json": json.dumps(report, indent=1) + "\n", "summary.txt": "\n".join(lines) + "\n",
                  "junit.xml": "\n".join(junit) + "\n",
                  "status": "ok\n" if counts["FAIL"] + counts["BLOCKED"] == 0 else "failed\n"})
    # Import files instead of embedding all logs in GraphQL arguments and telemetry.
    # One directory snapshot also avoids hundreds of overlay filesystem layers.
    with tempfile.TemporaryDirectory(dir=".") as temporary:
        for name, contents in files.items():
            path = Path(temporary) / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(contents, encoding="utf-8")
        # Materialize the immutable snapshot before deleting its local source.
        return await dag.current_module().workdir(os.path.relpath(temporary)).sync()
