# Working in this repo

tilrd: the tilr terminal server and its client. A Rust workspace: `tilr-proto` (wire
protocol), `tilr-bus` (the bus protocol and its Rust client), `tilr-screen` (screen model
on libghostty-vt), `tilrd` (the server binary `tilrd`), `tilr-panes` (the pane provider and
the pane process, built into `tilrd`), `tilrd-common` (what the two share), `tilr` (the
client binary `tilr`, which starts tilrd when none runs) and
`tilr-driver` (a scripted client for the black-box tests in `itests/`). README.md describes
the server, the client, the protocol and the build; USE_CASES.md lists what the tests
cover, itests/USE_CASES.md what the black-box tests cover. Repo-specific notes go below
the line.

## Before every commit

- **The checks CI runs must be green** (`.github/workflows/ci.yml`); green here, green there:

  ```sh
  cargo fmt --all --check
  cargo clippy --workspace --all-targets --locked -- -D warnings
  cargo clippy --workspace --all-targets --features tilrd/failpoints --locked -- -D warnings
  cargo nextest run --workspace --features tilrd/failpoints --locked
  cargo deny --locked check
  gitleaks git --redact --no-banner --exit-code 1 --log-opts=HEAD .
  cargo build -p tilrd -p tilr-driver --locked
  PATH="${CARGO_TARGET_DIR:-$PWD/target}/debug:$PATH" uv run --no-project python3 -m unittest discover -s itests/tests -v
  TILRD="${CARGO_TARGET_DIR:-$PWD/target}/debug/tilrd" scripts/sdk-check.sh
  ```

  Run discovery in an isolated Linux network namespace with loopback up. The
  port stand needs 127.0.0.1:7890 exclusively. On a shared worker without
  namespace support, use the [split check](itests/README.md#unit-tests)
  in place of discovery. The isolated wf-green container and Linux CI runner
  must run the full command. Verbose output identifies any missing prerequisites.

  Before promoting `dev` to `main`, wf-green runs the Linux gates listed in
  [`.wf-green.yaml`](.wf-green.yaml) through the repository's Dagger module on
  Debian 12. It runs the full suite and the MSRV check below. Before each commit,
  scan the history of `HEAD` with `gitleaks git` as above. The promotion check
  receives a Git archive without `.git`, so it runs `gitleaks dir` on the exported
  tree before building. Commit fingerprints do not suppress tree findings.
  Run `scripts/test-wf-green.sh` on Linux with Cargo, rustfmt, clippy,
  gitleaks and uv to verify that Linux-only warnings and a failing Python
  unit test each stop promotion.

  `scripts/sdk-check.sh` (CI's job `sdk`, two tiers as `test`) checks that the generated
  schema code under `sdk/` is what `crates/tilr-bus/proto/` generates
  (`scripts/gen-bus-sdk.sh --check`; after a schema change run `scripts/gen-bus-sdk.sh`
  and commit the result), then runs `deno fmt --check`, `deno lint`, `deno check` and
  `deno test -A` in `sdk/deno`, and `ruff format --check`, `ruff check`, `mypy` and `pytest` (all
  through `uv run`) in `sdk/python`, against `target/debug/tilrd` (or `TILRD`).

  CI also checks the MSRV (`rust-version` in Cargo.toml, `cargo +1.99 check --workspace
  --all-targets --features tilrd/failpoints --locked`) and runs the tests on Linux and macOS.
  CI has two tiers under the same job names: a pull request runs the tests on Linux only with
  the nextest profile `quick` (`NEXTEST_PROFILE=quick`: all but the slow tests listed in
  `.config/nextest.toml`; add a test of 3 s or more there); the merge queue, release branches
  and the nightly run on `main` run every test on Linux and macOS. Locally run them all.
  `scripts/linux.sh` runs
  the suite in a Linux container from another OS (`scripts/linux.sh cargo clippy ...` the
  lint), as a non-root user with a passwd entry and a home directory, like CI's `runner`
  (`scripts/linux-entrypoint.sh`): root skips file permission checks and has another login
  shell setup, so a run as root does not show what CI will. `TILR_LINUX_USER=root` runs as
  root when that is what you want.
- `cargo fmt --all` fixes formatting. Clippy findings are fixed, not silenced; an `#[allow]`
  names the lint and says why.
- `Cargo.lock` is committed; every cargo command in CI runs with `--locked`.
- Do not bypass hooks or checks with `--no-verify`.

## Build prerequisites

- Rust (stable; MSRV in `rust-version`), [Zig](https://ziglang.org) 0.15.2 (libghostty-vt-sys
  builds Ghostty with it) and `protoc` (tilr-proto's build.rs). `scripts/install-tools.sh DIR`
  installs the pinned Zig, protoc and cargo-nextest (which runs the tests), as CI does.
- The bus SDKs (`sdk/`) need [Deno](https://deno.com) and [uv](https://docs.astral.sh/uv/)
  (which fetches Python 3.12 and the locked packages of `sdk/python/uv.lock`), and protoc
  36.2 for `scripts/gen-bus-sdk.sh`: `scripts/install-tools.sh DIR deno uv protoc` installs
  the pinned ones. Python runs through `uv run`.
- Without a shared package, the first build needs network access: libghostty-vt-sys clones
  Ghostty at a pinned commit. `scripts/build-ghostty-vt.sh` builds a shared package once;
  set PKG_CONFIG_PATH to its share/pkgconfig directory (README, "Build").
- macOS (checked 2026-10-19): Zig 0.15.2 fails with the macOS 27.0 SDK on this
  Mac; the tracked `.cargo/config.toml` selects CLT MacOSX15.4.sdk. Check it with
  `DEVELOPER_DIR=/Library/Developer/CommandLineTools xcrun --sdk macosx15.4 --show-sdk-path`.
  After a Zig upgrade passes a clean build with the current SDK, remove the SDK
  pin and installer preflight; see README ("Build").

## Commits

- Write clear commit messages; release versions are selected by tags.
- **No AI attribution**: no "Generated with …" lines, no agent `Co-Authored-By`.
- One logical change per commit; short branches (`feat/12-short-name`), squash-merged into
  `main`, which stays green.

## Releases

- Nothing is released from `main`. On the owner's word a release branch `release/X.Y` is cut
  from a commit of `main`; fixes for it land in `main` first and are cherry-picked into it.
- `.github/workflows/release.yml` creates candidates on pushes to `release/X.Y` and stable
  releases on owner-created `vX.Y.Z` tag pushes from `bin/release`. Stable tags must point
  into the matching release branch history. RC tag pushes are excluded from the caller.
  The pinned shared workflow selects the tag and GitHub Release; this repository builds,
  signs, notarizes and uploads binaries, then publishes stable to latest/install.sh and
  candidates to beta. Tag versions stamp binaries through `TILR_BUILD_VERSION`; their
  numeric version must be at least the Cargo workspace version. No release version commit
  or generated changelog is required.
- `scripts/release.sh --publish` / `--upload-only` need `CLOUDFLARE_ACCOUNT_ID` exported
  (in CI the `cdn` environment's variable), plus AWS keys scoped to objects in tilr-cdn.
  For manual publishing, Infisical `/cloudflare` in `prod` supplies `CF_ACCOUNT_ID` and
  `R2_CDN_TOKEN`: export `CLOUDFLARE_ACCOUNT_ID` from `CF_ACCOUNT_ID`, use the token ID
  as `AWS_ACCESS_KEY_ID`, and the lowercase hex SHA-256 of the token value (without a
  newline) as `AWS_SECRET_ACCESS_KEY`. README's Releases section has a runnable example.
- Cargo versions describe development metadata; release versions come from tags. Cargo files
  remain unchanged during CI release builds; GitHub generates stable release notes.
- The `aarch64-unknown-linux-gnu` release build (on `ubuntu-24.04-arm`, free only for public
  repos) is off by default: set repo variable RELEASE_LINUX_ARM64=true once the repo is
  public to enable the arm64 build. While it is off, the release and the CDN get
  `linux-x86_64` only and `releases/linux-aarch64/latest` is left as it is.
- The CDN layout (`releases/<platform>/latest` (stable), `releases/<platform>/beta` (candidates),
  `releases/<version>/tilr-<version>-<platform>.tar.gz` holding `tilrd` and `tilr`, with its
  `.sha256`) is what `tilrd update` (`crates/tilrd/src/update.rs`, run by `tilr update`) and
  the installer (`scripts/install.sh`, which `tilr.sh` serves and the black-box tests run) read: do
  not change one without the others.

## Secrets

- Assume the repo is public: no tokens, keys, `.env` files or personal data in code, tests,
  fixtures or commit messages. gitleaks scans the history in CI.
- For a manual scan, run this Bash snippet from the repository root. It scans the
  committed source tree at `HEAD`, including dotfiles. The export excludes local
  build artifacts such as `target/` and uncommitted changes.

  ```bash
  (
    set -e -o pipefail
    scan_dir=$(mktemp -d)
    trap 'rm -rf -- "$scan_dir"' EXIT
    git archive HEAD | tar -xf - -C "$scan_dir"
    gitleaks dir --redact --no-banner --exit-code 1 "$scan_dir"
  )
  ```

---

## This repo

- One supervisor process accepts clients, is the broker of the bus and runs its instances;
  the panes are served by the pane provider `tilrd panes` (`crates/tilr-panes`), the built-in
  instance `panes`, whose children are the pane processes (one per pane, owning the pty, the
  shell and the screen model). `tilr.v1` pane messages are forwarded to it
  (`crates/tilrd/src/bus/forward.rs`). A reload execs the new executable in place in the
  supervisor (its instances keep running), then in the pane provider and the pane
  processes, and hands state over through files in the runtime directory.
- The cargo feature `panes` of `tilrd` (on by default) builds the pane provider in. CI checks
  only the default; after a change to what the core and `tilr-panes` share, also run
  `cargo clippy -p tilrd --all-targets --no-default-features --locked -- -D warnings`.
- Tests in `crates/tilrd/tests/` (and `crates/tilr/tests/` for the client) start the real server and drive it as a client; the
  shared harness is `tests/common/mod.rs`. A test's name states its use case; add the use case
  to USE_CASES.md with the test.
- `failpoints` (`crates/tilrd-common/src/fail.rs`) is a test-only feature; a release is built
  without it.
- The protocol schema is `crates/tilr-proto/proto/tilr.proto`; clients copy it from here
  (the `server` plugin's `npm run proto`, the test client), so a change there is a protocol
  change. Before the first public release, keep `PROTOCOL_VERSION` at 1 for all changes.
  Afterward, bump only for incompatibility with a client or server of the previous public
  release, once per release as a separate step in its release milestone. Feature flags
  name only capabilities a server can be run without; see README "Protocol".
