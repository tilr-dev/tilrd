# release-process Specification

## Purpose

Covers how a release is built, checked and published: the version string baked into each executable, the Linux build in a container, the release archive and the CDN layout `scripts/release.sh` produces and uploads, the CI gates every change passes, and the release-please / GitHub release / CDN flow (`.github/workflows/ci.yml`, `.github/workflows/release.yml`). How `tilrd update` and the installer consume the layout is the `update` and `installation` specs.

## Requirements

### Requirement: Every build names its version
**ID**: release-process-every-build-names-its-version
Each executable SHALL carry a version `<package>-<commit>`: `<package>` is `TILR_BUILD_VERSION` or else `[workspace.package] version` (e.g. `0.1.0`); `<commit>` is `TILR_BUILD_COMMIT` if set and non-empty, else `git rev-parse --short HEAD`, else `dev`.

**Verified by**: `update::update_does_nothing_when_the_latest_release_is_the_one_installed` (it reads the version from `--version` and compares it with `latest`).

#### Scenario: Release build
- **WHEN** a release is built from commit `26449dd` of package version `0.1.0`
- **THEN** its version is `0.1.0-26449dd`

#### Scenario: Build without git
- **WHEN** a build runs where git cannot name the commit and `TILR_BUILD_COMMIT` is unset
- **THEN** the version is `0.1.0-dev`

### Requirement: --version prints the version and the platform
**ID**: release-process-version-prints-the-version-and-the-platform
`tilrd --version` SHALL print `tilrd <version> (<platform>)` and `tilr --version` `tilr <version> (<platform>)`, the platform being `<os>-<arch>` of the target as releases name it (`linux-aarch64`, `linux-x86_64`, `macos-aarch64`, `macos-x86_64`). `tilr version` SHALL print the client's line and the running server's version.

**Verified by**: `client::the_first_tilr_starts_a_detached_server_and_the_next_one_uses_it`, `update::update_installs_the_latest_release_and_the_running_server_keeps_its_shells`.

#### Scenario: Linux arm64 build
- **WHEN** `tilrd --version` runs on a release built for linux aarch64 from `26449dd`
- **THEN** it prints `tilrd 0.1.0-26449dd (linux-aarch64)`

#### Scenario: Intel macOS build
- **WHEN** `tilrd --version` runs on a release built for x86_64 macOS
- **THEN** its platform is `macos-x86_64`

### Requirement: Linux binaries are built in a Debian 12 container
**ID**: release-process-linux-binaries-are-built-in-a-debian-12-container
`scripts/linux-build.sh` SHALL run `cargo build --release -p tilrd -p tilr` (no `failpoints`) through `scripts/linux.sh` in the image of `scripts/linux.Dockerfile` (`rust:1.99-bookworm` pinned by digest: glibc 2.36, `protobuf-compiler`, Zig 0.15.2 from `scripts/install-tools.sh`) for the architecture `TILR_LINUX_PLATFORM` names (default the host's), passing `TILR_BUILD_VERSION` and `TILR_BUILD_COMMIT` in, and copy the results to `dist/linux-<arch>/tilrd` and `dist/linux-<arch>/tilr`.

**Verified by**: `release::the_linux_build_runs_in_the_pinned_debian_12_image` (static: `scripts/linux.Dockerfile` and `scripts/linux-build.sh`).

#### Scenario: amd64 from another machine
- **WHEN** `TILR_LINUX_PLATFORM=linux/amd64 scripts/linux-build.sh` runs
- **THEN** `dist/linux-x86_64/tilrd` and `dist/linux-x86_64/tilr` are written

### Requirement: A release is built from a clean commit
**ID**: release-process-a-release-is-built-from-a-clean-commit
`scripts/release.sh` SHALL refuse to build when `git status --porcelain` is not empty (`uncommitted changes: a release is built from a commit`, exit 1). The version SHALL be the package version, `-`, and the short commit: the package version is `TILR_BUILD_VERSION` if set and non-empty, else the root `Cargo.toml`'s first `version = "..."`. Both SHALL be passed to the build, as `TILR_BUILD_VERSION` and `TILR_BUILD_COMMIT`, so the binaries name the version.

**Verified by**: `release::a_dirty_tree_builds_no_release`, `release::a_release_is_named_after_the_package_version_and_the_commit` and `release::a_release_is_named_after_the_build_version_when_given`.

#### Scenario: Dirty tree
- **WHEN** `scripts/release.sh` runs with an uncommitted change
- **THEN** it prints `uncommitted changes: a release is built from a commit` and exits 1 without building

#### Scenario: A release candidate's version
- **WHEN** `TILR_BUILD_VERSION=0.3.0-rc.1 scripts/release.sh linux-x86_64` runs at commit `26449dd`
- **THEN** the binaries say `0.3.0-rc.1-26449dd` and `releases/linux-x86_64/latest` in `dist/cdn` is `0.3.0-rc.1-26449dd`

### Requirement: Platforms are built per argument
**ID**: release-process-platforms-are-built-per-argument
`scripts/release.sh [--publish] [PLATFORM...]` SHALL build each platform given, `linux-aarch64` (Docker `linux/arm64`) `linux-x86_64` (`linux/amd64`), `macos-aarch64` (`aarch64-apple-darwin`) or `macos-x86_64` (`x86_64-apple-darwin`), default `linux-aarch64`; another name SHALL fail with `unknown platform: <name>` and exit 2. Each platform SHALL get its own `latest`, so a release can be out for one platform and not yet another.

**Verified by**: `release::each_platform_given_is_built_with_its_own_latest` and `release::an_unknown_platform_is_refused`.

#### Scenario: Unknown platform
- **WHEN** `scripts/release.sh linux-riscv64` runs
- **THEN** it prints `unknown platform: linux-riscv64` and exits 2

#### Scenario: Both macOS architectures
- **WHEN** `scripts/release.sh macos-aarch64 macos-x86_64` runs on macOS with signing and notarization configured
- **THEN** it builds both Apple targets and produces their separate CDN archives, checksums and latest pointers

### Requirement: The CDN layout is one archive per platform
**ID**: release-process-the-cdn-layout-is-one-archive-per-platform
Per platform, `scripts/release.sh` SHALL stage in `dist/cdn` the versioned `tilr-<version>-<platform>.tar.gz`, its `.sha256`, and `releases/<platform>/latest`. Public stable and beta SHALL use `latest` and `beta` respectively, with adjacent `<latest|beta>.manifest.json` authenticating version, channel (`stable` or `beta`), platform, archive name and SHA-256. Both channels SHALL use the same versioned archives and local staging layout.

**Verified by**: itests `UC-001` (`uc_001.py::the_installer_puts_tilrd_and_tilr_in_local_bin_without_root`), whose CDN publishes this layout (`LocalCdn.publish`).

#### Scenario: One platform built
- **WHEN** `scripts/release.sh linux-x86_64` finishes for `0.1.0-26449dd`
- **THEN** its `.sha256` contains `<hex>  <archive>`, the local latest contains `<version>\n`, and the archive holds `tilrd` and `tilr` mode 0755, `LICENSE-APACHE`, `LICENSE-MIT` and `README.md` at its top level
- **AND** `dist/cdn/releases/0.1.0-26449dd/` holds `tilr-0.1.0-26449dd-linux-x86_64.tar.gz` and its `.sha256`, and `releases/linux-x86_64/latest` is `0.1.0-26449dd`

### Requirement: The CDN layout is a contract with the updater and the installer
**ID**: release-process-the-cdn-layout-is-a-contract-with-the-updater-and-the-installer
The layout SHALL NOT change without `tilrd update` (`crates/tilrd/src/update.rs`) and the installer changing with it. Releases SHALL be published as the archive only, not also under the loose names of earlier releases (`tilrd-<platform>`, `tilr-server-<platform>`, `tilr-<platform>`). **BREAKING** (2a8b425): updaters from before the archive find no new release and are reinstalled once.

**Verified by**: `release::the_layout_release_sh_writes_is_what_tilrd_update_reads`.

#### Scenario: A release published
- **WHEN** a release is published for `linux-x86_64`
- **THEN** `releases/<version>/` holds only `tilr-<version>-linux-x86_64.tar.gz` and its `.sha256` for that platform, with signed metadata beside the selected channel pointer

### Requirement: Publishing uploads the archive before latest
**ID**: release-process-publishing-uploads-the-archive-before-latest
With `--publish` and optional `--channel stable|beta` (default `stable`), `scripts/release.sh` SHALL upload each platform's archive and checksum before its signed manifest and selected pointer: `releases/<platform>/latest` for stable or `releases/<platform>/beta` for beta. Uploads SHALL use AWS CLI `aws s3 cp` to bucket `tilr-cdn` (`https://cdn.tilr.dev`) with the endpoint, metadata and success output specified below.

**Verified by**: `release::publishing_uploads_the_archive_and_its_checksum_before_latest`, `release::beta_publication_uploads_only_archives_checksums_and_selected_beta_pointers`, `release::beta_publication_failure_does_not_advance_the_pointer_or_publish_the_installer`.

#### Scenario: Publish two platforms
- **WHEN** `scripts/release.sh --publish linux-aarch64 linux-x86_64` runs with S3 credentials scoped to objects in `tilr-cdn`
- **THEN** each platform's archive and checksum are uploaded before its signed manifest and `latest`
- **AND** uploads use endpoint `https://<CLOUDFLARE_ACCOUNT_ID>.r2.cloudflarestorage.com`, region `auto`
- **AND** archives use `application/gzip`, checksums use `text/plain; charset=utf-8`, both with `public, max-age=31536000, immutable`; pointers use `text/plain; charset=utf-8` with `no-cache`
- **AND** stdout prints `published <version> for: <platforms>`

#### Scenario: Publish a candidate
- **WHEN** `scripts/release.sh --publish --channel beta linux-x86_64` runs
- **THEN** the archive and checksum are uploaded before the signed beta manifest and beta; latest and install.sh are untouched

### Requirement: Uploading needs the bucket's account id
**ID**: release-process-uploading-needs-the-bucket-s-account-id
`scripts/release.sh --publish` and `--upload-only` SHALL fail with `CLOUDFLARE_ACCOUNT_ID is not set: export the account id of the tilr-cdn bucket ...` and exit 2 when `CLOUDFLARE_ACCOUNT_ID` is not exported, before building or uploading anything.

**Verified by**: `release::publishing_without_the_account_id_does_nothing`.

#### Scenario: No account id
- **WHEN** `scripts/release.sh --publish` runs with `CLOUDFLARE_ACCOUNT_ID` unset
- **THEN** it says `CLOUDFLARE_ACCOUNT_ID is not set` and exits 2 before building or uploading

### Requirement: --upload-only uploads what earlier builds laid out
**ID**: release-process-upload-only-uploads-what-earlier-builds-laid-out
`scripts/release.sh --upload-only <platforms>` SHALL build nothing; it SHALL check that every platform given has a `dist/cdn/releases/<platform>/latest`, that all name the same version and that each archive matches its `.sha256`, then sign all selected manifests before any upload and upload them as `--publish` does, with the same optional `--channel stable|beta`. Unselected platforms and channels SHALL remain unchanged.

**Verified by**: `release::upload_only_checks_what_was_built_and_leaves_other_platforms_alone`, `release::beta_publication_uploads_only_archives_checksums_and_selected_beta_pointers`.

#### Scenario: No staged platform
- **WHEN** a selected platform has no local latest file
- **THEN** upload-only fails with `nothing built for <platform>: no ...` before uploading

#### Scenario: Platforms built as different versions
- **WHEN** `linux-aarch64` was built as one version and `linux-x86_64` as another and `--upload-only` is given both
- **THEN** it says `<platform> is built as <v1>, not <v2>`, exits 1 and uploads nothing

#### Scenario: Upload a staged candidate
- **WHEN** a candidate is staged under local latest and `--upload-only --channel beta` runs for selected platforms
- **THEN** no build runs and only their archives, checksums, signed beta manifests and beta pointers are uploaded

### Requirement: CI gates every change
**ID**: release-process-ci-gates-every-change
Pull requests into `main` or `release/**`, merge queue groups, pushes to `release/**`, the nightly and manual runs SHALL run `.github/workflows/ci.yml`: `cargo fmt --all --check`; clippy `--workspace --all-targets --locked -- -D warnings`, with and without `--features tilrd/failpoints`; `cargo nextest run --workspace --features tilrd/failpoints --locked` on Linux and macOS 15; `cargo check` with failpoints at the MSRV 1.99; `cargo deny check`; `gitleaks git`. A push to `main` SHALL NOT run it.

**Verified by**: `release::ci_runs_every_gate_of_agents_md` (static: `.github/workflows/ci.yml`).

#### Scenario: A lint finding
- **WHEN** a pull request has a clippy warning
- **THEN** the `fmt + clippy` job fails and the change is not merged

#### Scenario: A release branch fix is checked
- **WHEN** a fix pull request into `release/0.3` is opened or updated
- **THEN** the same checks run on it as on a pull request into `main`

#### Scenario: Build at the minimum supported Rust version
- **WHEN** CI runs the MSRV job
- **THEN** it installs Rust 1.99 and runs `cargo check --workspace --all-targets --features tilrd/failpoints --locked`

#### Scenario: A merged pull request
- **WHEN** the merge queue pushes a group's commit to `main`
- **THEN** no CI run starts for that push

### Requirement: CI smoke-tests the built executables
**ID**: release-process-ci-smoke-tests-the-built-executables
CI SHALL build `tilrd` and `tilr` in debug and check, for each, that `--version` is `<name> <package version>-<short commit> (<platform>)` and that `--help` runs.

**Verified by**: `release::ci_smoke_tests_both_executables` (static: `.github/workflows/ci.yml`).

#### Scenario: Wrong version string
- **WHEN** the built `--version` of either does not name the package version and the commit
- **THEN** the `test` job fails

### Requirement: Build tools are pinned and checked
**ID**: release-process-build-tools-are-pinned-and-checked
`scripts/install-tools.sh DIR [zig|protoc|nextest]` SHALL install Zig 0.15.2, protoc 36.2 and cargo-nextest 0.9.149 into `DIR` for Linux or macOS on x86_64 or aarch64, each checked against a pinned SHA-256; CI, release jobs and the Linux build image SHALL use it.

**Verified by**: `release::build_tools_are_pinned_by_checksum_and_used_everywhere` (static: `scripts/install-tools.sh`, the workflows and `scripts/linux.Dockerfile`).

#### Scenario: Install both
- **WHEN** `scripts/install-tools.sh "$RUNNER_TEMP/tools"` runs on Linux x86_64
- **THEN** `DIR/zig`, `DIR/protoc` and `DIR/cargo-nextest` are in place after their checksums matched

### Requirement: The CDN gets the release last
**ID**: release-process-the-cdn-gets-the-release-last
After GitHub assets are attached, the `cdn` job SHALL verify each built platform carries `<tag version>-<commit>` and sign manifests and upload its completed `dist/cdn` layout with `scripts/release.sh --upload-only --channel <channel> <platforms>`, for both stable tag releases and candidates. The channel SHALL be stable for a release and beta for a candidate. Both macOS platforms SHALL always be included; Linux arm64 SHALL remain optional.

**Verified by**: `release::the_cdn_job_runs_after_the_assets_and_uploads_only_what_was_built` (static: `.github/workflows/release.yml`).

#### Scenario: arm64 off
- **WHEN** `RELEASE_LINUX_ARM64` is not `true` and a release is made
- **THEN** the `macos-aarch64`, `macos-x86_64` and `linux-x86_64` archives, checksums and `latest` are uploaded and `releases/linux-aarch64/latest` is unchanged

#### Scenario: macOS publication
- **WHEN** both macOS builds complete and GitHub assets are attached
- **THEN** the CDN job uploads each macOS archive and checksum before that platform's selected channel pointer (latest for stable, beta for a candidate), without rebuilding or re-signing

#### Scenario: CDN credentials
- **WHEN** the CDN job publishes a release
- **THEN** it uses environment `cdn`, restricted to `release/*` branches and `v*` tags, with bucket-scoped `AWS_ACCESS_KEY_ID` and `AWS_SECRET_ACCESS_KEY` secrets and the `CLOUDFLARE_ACCOUNT_ID` variable. The signing step SHALL use the `TILR_UPDATE_SIGNING_KEY` secret (Ed25519 PEM); build jobs SHALL embed the public `TILR_UPDATE_PUBLIC_KEY` repository variable and SHALL NOT receive the private key

#### Scenario: Candidate publication
- **WHEN** candidate GitHub assets have been attached
- **THEN** the CDN job uploads completed archives and checksums before signed beta manifests and beta for enabled platforms, without rebuilding or modifying latest or install.sh

### Requirement: Releases are cut from release branches
**ID**: release-process-releases-are-cut-from-release-branches
Nothing SHALL be released from `main`. Branch pushes to `release/X.Y` SHALL create candidates; owner-created stable `vX.Y.Z` tag pushes SHALL release only commits in the matching branch history. Fixes SHALL land in main first and then be cherry-picked; release branches SHALL NOT be merged back into main.

**Verified by**: `release::releases_run_only_on_release_branches` (static: `.github/workflows/release.yml` and the pinned shared workflow).

#### Scenario: Owner selects the release
- **WHEN** the owner prepares a release line
- **THEN** `release/X.Y` is cut from a commit of main on the owner's explicit instruction
- **AND** the owner creates the stable tag through `bin/release`, without requiring conventional commits, a version commit or a generated changelog

#### Scenario: A pull request is merged into main
- **WHEN** a pull request is merged into `main`
- **THEN** the release workflow does not run: no release candidate, GitHub release or CDN upload

#### Scenario: A fix for a release
- **WHEN** a fix is needed for `release/0.3`
- **THEN** it is merged into `main` through a pull request first and then cherry-picked into `release/0.3`
- **AND** no workflow merges `release/0.3` or a release back into `main`

### Requirement: A push to a release branch builds a release candidate
**ID**: release-process-a-push-to-a-release-branch-builds-a-release-candidate
A push to `release/X.Y` whose commit does not already carry a stable tag on that line SHALL tag the pushed commit `vX.Y.Z-rc.N` and create a GitHub prerelease with the same archives and `.sha256` per target as a release, built and checked as a release is, the binaries naming `X.Y.Z-rc.N-<commit>`. The CDN SHALL receive the candidate archives and checksums and update only the beta pointers; latest and install.sh SHALL NOT be touched.

**Verified by**: `candidate.test.cjs` in the pinned shared workflow (the candidate script with a stub GitHub CLI), `release::a_release_candidate_is_built_like_a_release_and_publishes_to_beta` (static: `.github/workflows/release.yml` and the pinned shared workflow).

#### Scenario: The first candidate
- **WHEN** `release/0.3` is pushed and no `v0.3.*` tag exists
- **THEN** `Z` is 0 until a stable `vX.Y.*` tag exists, then one more than its highest patch; `N` is one more than the highest `vX.Y.Z-rc.*`
- **AND** the pushed commit is tagged `v0.3.0-rc.1` and a GitHub prerelease `v0.3.0-rc.1` gets `tilr-v0.3.0-rc.1-<target>.tar.gz` and its `.sha256` for every enabled target

#### Scenario: A cherry-pick after a candidate
- **WHEN** a fix is cherry-picked into `release/0.3` and `v0.3.0-rc.1` and `v0.3.0-rc.2` exist
- **THEN** the new commit is tagged `v0.3.0-rc.3`

#### Scenario: A candidate after a release
- **WHEN** `v0.3.0` is released and a fix is later cherry-picked into `release/0.3`
- **THEN** the new commit is tagged `v0.3.1-rc.1`

#### Scenario: A re-run on the same commit
- **WHEN** the workflow is re-run for a commit that already carries a candidate tag of its line, even after a later release
- **THEN** that tag is reused and no new candidate is tagged

#### Scenario: A re-run on the release commit
- **WHEN** the workflow is re-run for the commit tagged `v0.3.0` after its build or upload failed
- **THEN** no candidate is tagged and nothing is built in place of the release

#### Scenario: Candidate tags do not retrigger stable builds
- **WHEN** automation creates `v0.3.0-rc.1`
- **THEN** the caller excludes that tag push and does not invoke stable validation

#### Scenario: A branch not named release/X.Y
- **WHEN** a branch `release/next` is pushed
- **THEN** the release workflow fails with `release branches are named release/X.Y` before any tag or release mutation: no release, candidate or build

#### Scenario: The CDN is left alone
- **WHEN** a release candidate is built, its prerelease has its assets and the stable CDN channel already exists
- **THEN** the stable CDN channel is left alone: the `cdn` job publishes beta and no `latest` or `install.sh` changes

#### Scenario: Shared orchestration
- **WHEN** a release branch is pushed
- **THEN** the caller invokes `tilr-dev/.github/.github/workflows/release-branch.yml` at a fixed full commit with the same implementation pin for validation and candidate selection
- **AND** artifact builds and publication remain in this repository

### Requirement: Specification merge readiness diagnostics
**ID**: release-process-specification-merge-readiness-diagnostics
Before fetching a pull request's test merge for specification authorization, the trusted check SHALL read the pull request through the GitHub API with pull-requests read permission, with the shared helper `spec_merge.py` downloaded from a fixed gitpm commit and checked against its pinned digest. It SHALL tell a conflict with `main` from a pending or stale merge result, and SHALL inspect candidate Git objects without executing candidate code.

**Verified by**: `release::the_spec_change_check_compares_main_with_the_test_merge` (static: `.github/workflows/spec-change.yml`).

#### Scenario: Pull request conflicts with main
- **WHEN** the API reports mergeable false for a head SHA matching the requested candidate SHA
- **THEN** the check fails immediately with a conflict diagnostic naming the task branch
- **AND** it does not advise re-running the job

#### Scenario: GitHub is still computing the merge
- **WHEN** mergeable is null or the fetched merge commit does not have the requested candidate SHA as its second parent
- **THEN** the check waits and reads the API again for up to approximately 60 seconds
- **AND** it proceeds once the API head SHA matches the candidate SHA, mergeable is true and the merge commit has the candidate SHA as its second parent
- **AND** it uses the first parent of that verified merge as the comparison baseline

#### Scenario: API response describes a stale head
- **WHEN** the API head SHA differs from the requested candidate SHA
- **THEN** the check treats that response as stale and reads the API again within the existing deadline

#### Scenario: Command fails
- **WHEN** the API or Git command fails or times out
- **THEN** the check fails with a diagnostic identifying the command and preserving its error output

#### Scenario: Merge result remains stale
- **WHEN** the merge result remains pending or stale until the wait deadline
- **THEN** the check fails with the diagnostic that GitHub has not updated the merge result and advises re-running the job

### Requirement: Pinned Zig uses a compatible macOS SDK in clean worktrees
**ID**: release-process-pinned-zig-uses-a-compatible-macos-sdk-in-clean-worktrees
While the build tools use Zig 0.15.2, the repository SHALL select the Command Line Tools macOS 26.5 SDK by default for Cargo builds and the shared Ghostty builder on macOS, including clean worktrees without local Cargo configuration, and Zig SHALL build Ghostty against the SDK named by `SDKROOT`. A caller MAY select another installed macOS SDK with `DEVELOPER_DIR` and `SDKROOT`. The Linux build image SHALL continue to build without a macOS SDK.

#### Scenario: Direct clean macOS build
- **WHEN** a fresh worktree on a Mac with the Command Line Tools macOS 26.5 SDK runs `cargo build --locked` with an empty target directory, no shared Ghostty package and a default macOS 27.x SDK
- **THEN** `libghostty-vt-sys` 0.2.2 builds with Zig 0.15.2 using the macOS 26.5 SDK and the build succeeds without environment variables set by the caller

#### Scenario: Zig follows SDKROOT
- **WHEN** Zig asks `xcrun --sdk macosx --show-sdk-path` for the SDK during the Ghostty build and `SDKROOT` names another SDK than the default
- **THEN** the checked-in `xcrun` wrapper first on Zig's `PATH` answers with `SDKROOT`, and every other `xcrun` query goes to Apple's `xcrun`

#### Scenario: CI uses Xcode's macOS 15.4 SDK
- **WHEN** a macOS CI or release runner has macOS 15.4 SDK in Xcode 16.3 rather than Command Line Tools
- **THEN** the workflow selects that Xcode and SDK with `DEVELOPER_DIR` and `SDKROOT` for the installer and Cargo build

#### Scenario: Linux build image
- **WHEN** `scripts/linux.sh cargo build --workspace --features tilrd/failpoints --locked` runs
- **THEN** the build succeeds without a macOS SDK

**Verified by**: `release::the_pinned_zig_selects_a_compatible_macos_sdk` (static: workflows), `scripts/test-macos-sdk.sh` (Cargo defaults and the `xcrun` wrapper), `ghostty_script::shared_ghostty_build_reuses_complete_toolchain_prefixes` (the wrapper on the shared builder's Zig `PATH`), a fresh macOS build, and a fresh Linux workspace build via `scripts/linux.sh`.

### Requirement: macOS Zig installer checks its SDK
**ID**: release-process-macos-zig-installer-checks-its-sdk
`scripts/install-tools.sh DIR zig` on macOS SHALL verify the selected macOS SDK (`SDKROOT`, by default the Command Line Tools macOS 26.5 SDK) before downloading Zig and SHALL fail with setup guidance when it is absent.

#### Scenario: Missing compatible SDK during tool installation
- **WHEN** `scripts/install-tools.sh DIR zig` runs on macOS without the selected macOS SDK
- **THEN** it fails before downloading Zig and explains how to install or select the required SDK

#### Scenario: Caller selects an Xcode SDK
- **WHEN** `DEVELOPER_DIR` and `SDKROOT` select an installed Xcode SDK, as CI does with Xcode 16.3's macOS 15.4 SDK
- **THEN** the installer accepts that SDK and continues

**Verified by**: `release::the_macos_zig_installer_checks_its_sdk_before_download` (runs the mocked installer preflight in `scripts/test-macos-sdk.sh`).

### Requirement: Linux worktrees isolate build outputs
**ID**: release-process-linux-worktrees-isolate-build-outputs
`scripts/linux.sh` SHALL mount a persistent cargo target volume specific to the physical worktree path and platform, named `tilr-linux-target-<path hash><platform suffix>`. The cargo registry SHALL remain shared per platform. `scripts/linux-build.sh` SHALL build and copy binaries from the same selected target.

**Verified by:** `linux_script::parallel_worktrees_keep_their_linux_build_outputs` and `scripts/test-linux.py --docker`.

#### Scenario: Overlapping builds
- **WHEN** worktree A builds its binary and waits, and worktree B (even with an identical directory basename) builds a different binary before A resumes
- **THEN** both commands succeed and A still runs its own binary

#### Scenario: Reuse and cleanup
- **WHEN** the same physical checkout is invoked again, including through a symlink
- **THEN** it uses the same target, which can be removed with `docker volume rm <volume name>` after its containers stop

#### Scenario: Volume naming and platform separation
- **WHEN** a checkout runs a command for a selected `TILR_LINUX_PLATFORM`
- **THEN** the path hash is Git's hash-object of its physical absolute checkout path followed by a newline
- **AND** the platform suffix replaces each non-lowercase-alphanumeric character of `TILR_LINUX_PLATFORM` with `-` (empty when unset)
- **AND** the same platform uses the same shared registry while different platforms use separate target and registry volumes

#### Scenario: Linux release copy
- **WHEN** `scripts/linux-build.sh` builds release binaries in a worktree
- **THEN** the copied `dist/linux-<arch>/tilrd` and `tilr` come from that worktree's target

### Requirement: Linux commands run their built image
**ID**: release-process-linux-commands-run-their-built-image
`scripts/linux.sh` SHALL run the immutable image ID returned by its own successful build, even when another invocation rebuilds the shared image tag. A failed image build SHALL fail the invocation before running a container.

**Verified by:** `linux_script::parallel_worktrees_keep_their_linux_build_outputs`.

#### Scenario: Another worktree rebuilds the tag
- **WHEN** another worktree updates the platform's image tag between a build and its container start
- **THEN** the command still runs the image produced by its own build

#### Scenario: Failed build
- **WHEN** Docker fails to build the image
- **THEN** the script exits unsuccessfully without starting its command

### Requirement: Outgoing WebSockets use patched bundled roots
**ID**: release-process-outgoing-websockets-use-patched-bundled-roots
tilrd, tilr and tilr-driver SHALL verify outgoing secure WebSocket certificates and hostnames with the bundled Mozilla roots from webpki-roots >=1.0.10 and rustls-webpki >=0.103.16, without webpki-roots 0.26, native trust-store substitution or advisory ignores. Cloud control, `tilrd ps`, `tilr --connect` and tilr-driver SHALL use the same explicit rustls connector; plain WebSockets SHALL remain supported.

**Verified by**: unit tests in `crates/tilr-websocket/src/lib.rs`, `crates/tilr/src/conn.rs` and `crates/tilr-driver/src/session.rs`, and `cargo deny check`.

#### Scenario: Secure WebSocket peer
- **WHEN** Cloud control, `tilrd ps`, `tilr --connect` or tilr-driver connects to a secure WebSocket
- **THEN** it verifies the peer against the bundled roots and rejects an untrusted issuer or a hostname mismatch

#### Scenario: Plain WebSocket peer
- **WHEN** tilrd, tilr or tilr-driver connects to a plain WebSocket
- **THEN** it performs the WebSocket handshake without TLS and preserves request headers

#### Scenario: Dependency regression
- **WHEN** the dependency graph contains an affected roots or verifier release
- **THEN** the regression check or cargo deny fails instead of ignoring the advisory

### Requirement: The installer is published after the release it installs
**ID**: release-process-the-installer-is-published-after-the-release-it-installs
`scripts/release.sh --publish` and `--upload-only` SHALL, for the stable channel only, upload `scripts/install.sh` to `install.sh` in bucket `tilr-cdn` (`text/x-shellscript; charset=utf-8`, `public, max-age=300`) after the `latest` of every platform given, and SHALL NOT upload it when any of those uploads failed. Beta publication SHALL NOT upload install.sh, even after successful uploads. The served installer SHALL be the one the itests run (`scripts/install.sh`).

**Verified by**: `release::the_installer_is_uploaded_after_latest` (a test of `scripts/release.sh --upload-only` with a stub `aws` on `PATH` that logs its calls).

#### Scenario: Upload order
- **WHEN** `scripts/release.sh --upload-only linux-x86_64` runs with a stub `aws` that logs each `s3 cp`
- **THEN** the log names the archive, its `.sha256`, `releases/linux-x86_64/latest` and then `install.sh`, in that order

#### Scenario: A failed upload
- **WHEN** the stub `aws` fails on `releases/linux-x86_64/latest`
- **THEN** the script exits non-zero and `install.sh` is not uploaded

#### Scenario: Candidate installer isolation
- **WHEN** beta publication succeeds
- **THEN** install.sh is not uploaded

### Requirement: Shared Ghostty VT development build
**ID**: release-process-shared-ghostty-vt-development-build

The shared build script and Cargo fallback SHALL apply the checked-in patch to pinned Ghostty source. The script SHALL use ReleaseFast, baseline CPU, no application runtime and Cargo's default macOS SDK. It SHALL key prefixes by revision, patch content, Zig version, platform and SDK; publish libghostty-vt-static-tilr-erase-v1.pc only after completion; and reuse completed prefixes without cloning or rebuilding.

#### Scenario: Build and reuse a shared prefix
- **WHEN** a developer runs the shared build script with a supported Zig installation
- **THEN** it prints a prefix containing the static library and share/pkgconfig/libghostty-vt-static-tilr-erase-v1.pc
- **AND** a subsequent invocation with the same inputs reuses that prefix without cloning Ghostty or invoking zig build

#### Scenario: Toolchain identity changes
- **WHEN** the Ghostty revision, patch content, Zig version, platform or selected SDK changes
- **THEN** the script selects a distinct prefix

#### Scenario: Failed build is retried explicitly
- **WHEN** a shared build fails before completing
- **THEN** no completed prefix is published and a later invocation can build it again

### Requirement: Cargo discovers the shared Ghostty VT library
**ID**: release-process-cargo-discovers-the-shared-ghostty-vt-library

The tilr-screen graph SHALL enable patched libghostty-vt-sys pkg-config discovery. A matching patched library in PKG_CONFIG_PATH SHALL replace the source build; without it, the patched source fallback SHALL remain available. Discovery SHALL reject packages without the required patch identity. Developer documentation SHALL explain PKG_CONFIG_PATH and rebuilding after dependency or toolchain upgrades.

#### Scenario: Clean Cargo build with shared library
- **WHEN** a clean cargo build --tests runs with PKG_CONFIG_PATH pointing to the shared package
- **THEN** libghostty-vt-sys links that static library without cloning Ghostty or invoking zig build

#### Scenario: Cargo source fallback
- **WHEN** cargo build --tests runs without a discoverable shared package
- **THEN** libghostty-vt-sys builds the pinned Ghostty source with the checked-in patch

### Requirement: Interrupted shared Ghostty build recovery
**ID**: release-process-interrupted-shared-ghostty-build-recovery

The shared build script SHALL record its owner PID and serialize recovery with an advisory lock released on process exit. It SHALL preserve live owners, recover abandoned locks (including missing PIDs), remove abandoned temporary directories, replace incomplete prefixes before publication, and clean leftovers beside completed prefixes without rebuilding.

#### Scenario: Recover an abandoned build
- **WHEN** a lock records the PID of an exited process and temporary build directories remain
- **THEN** the next invocation builds and publishes the completed prefix
- **AND** no lock or temporary build directories remain

#### Scenario: Preserve an active build
- **WHEN** the lock records a live process PID
- **THEN** the invocation reports that a build is in progress without removing its lock or temporary directories

#### Scenario: Replace an incomplete prefix
- **WHEN** the destination exists without a completion marker
- **THEN** a successful build replaces it with the library and pkg-config file at the expected paths

#### Scenario: Interrupted owner initialization
- **WHEN** a previous build left a lock directory without a PID and no process holds the advisory lock
- **THEN** the next invocation recovers the directory and publishes a completed prefix

#### Scenario: Concurrent recovery
- **WHEN** one invocation holds the advisory lock while recovering an abandoned build
- **THEN** another invocation reports a build in progress without removing the first invocation's lock or working directory, even if the owner metadata is stale

#### Scenario: Interrupted cleanup after publication
- **WHEN** a completed prefix exists alongside an abandoned lock or temporary build directory
- **THEN** the next invocation removes the abandoned state under the advisory lock and reuses the prefix without fetching or building again

### Requirement: Builds are rebuilt only when the commit changes
**ID**: release-process-builds-are-rebuilt-only-when-the-commit-changes
The build scripts of `tilr` and `tilrd` SHALL watch the real git directory's `HEAD`
and `logs/HEAD`, resolved with `git rev-parse --git-path` so that clones and git
worktrees alike name files that exist, and SHALL watch no file when git cannot name
them or they do not exist.

**Verified by**: `build_script::every_watched_file_exists_and_the_git_head_is_watched` (in `tilr` and in `tilrd`).

#### Scenario: Repeated build in a git worktree
- **WHEN** `cargo build` runs twice without changes in a git worktree
- **THEN** the second build compiles nothing

#### Scenario: Checkout in a clone
- **WHEN** HEAD moves to another commit
- **THEN** the next build embeds the new commit in the version

#### Scenario: Build without git
- **WHEN** git is unavailable
- **THEN** no file is watched and the version is `<package>-dev`

### Requirement: The Linux dev container builds with line-tables-only debuginfo
**ID**: release-process-the-linux-dev-container-builds-with-line-tables-only-debuginfo
`scripts/linux.sh` SHALL pass `CARGO_PROFILE_DEV_DEBUG` into its container, `line-tables-only` unless the host's environment sets `CARGO_PROFILE_DEV_DEBUG`, in which case that value SHALL be passed instead, so by default the dev and test profile built there carries the same debuginfo as on a host whose cargo configuration sets `[profile.dev] debug = "line-tables-only"`, which the container does not see. Release builds SHALL be unaffected.

**Verified by**: `release::the_linux_dev_container_builds_with_line_tables_only_debuginfo` (static: `scripts/linux.sh`).

#### Scenario: Tests in the container
- **WHEN** `scripts/linux.sh` runs `cargo test` or `cargo build` in the dev profile
- **THEN** cargo in the container sees `CARGO_PROFILE_DEV_DEBUG=line-tables-only` and builds `target/debug/tilrd` with line tables only, not full debuginfo

#### Scenario: Override from the host
- **WHEN** `CARGO_PROFILE_DEV_DEBUG=full scripts/linux.sh cargo build -p tilrd` runs
- **THEN** cargo in the container sees `CARGO_PROFILE_DEV_DEBUG=full` and builds `target/debug/tilrd` with full debuginfo

### Requirement: Specification change authorization on main
**ID**: release-process-specification-change-authorization-on-main
Pull requests into main SHALL pass spec-change using the shared checker and read-only task credential to enforce intake Spec scope and Dan's authorization. PR authorization SHALL run only from the trusted pull_request_target workflow in main, never from candidate code. On merge_group checks_requested, the workflow SHALL report success as spec-change without repeating PR authorization; queue admission requires green PR checks.

#### Scenario: Existing specification is changed without authorization
- **WHEN** an intake-ready comment declares Spec scope and a pull request removes or changes existing specification lines without a matching spec-change entry from Dan
- **THEN** the check fails and lists the uncovered requirements

#### Scenario: Additions and the task's own change
- **WHEN** a pull request only adds requirements or edits its own change declared by intake
- **THEN** the check passes without an authorization block
- **AND** deltas that modify existing requirements still require authorization

#### Scenario: Authorized changes
- **WHEN** the task is in Review, Supervise, or Merge and every affected existing requirement and foreign change has a matching operation in Dan's spec-change block for this component
- **THEN** the check passes

#### Scenario: Bot impersonates authorization
- **WHEN** an authorization block is posted by a bot instead of Dan
- **THEN** the block does not authorize any changes

#### Scenario: Task predates scope declarations
- **WHEN** the task was created before 2026-10-22T21:02:26Z, is neither Done nor Canceled, and has a trusted intake-ready comment but no Spec scope line
- **THEN** the check passes as a legacy task
- **AND** the cutoff is the landing of the original authorization rule in dev

#### Scenario: Foreign change edited or archived
- **WHEN** a pull request edits or archives another task's change
- **THEN** the matching edit or archive entry from Dan is required

#### Scenario: Task data is unavailable
- **WHEN** the task cannot be identified, its creation date or column is unavailable, or its comments cannot be read completely
- **THEN** the check fails with an actionable error

#### Scenario: Local merge automation
- **WHEN** local merge automation invokes the checker with a repository, base, head, component, and task branch
- **THEN** the same authorization rules and exit status apply as in CI

#### Scenario: Candidate code cannot replace the checker
- **WHEN** a pull request changes checker scripts or workflow definitions
- **THEN** the check still runs the workflow from main, not a workflow file from the pull request
- **AND** the trusted workflow reads candidate Git objects without checking out or executing candidate files
- **AND** the shared checker content is downloaded from a fixed gitpm commit and verified against a digest pinned in main's workflow before execution, and a new commit or digest takes effect only through a pull request into main
- **AND** only the checker process receives the read-only task credential

#### Scenario: A branch behind main
- **WHEN** a task branch forked before `main` gained a requirement and the pull request leaves that requirement alone
- **THEN** the check compares `main` with GitHub's test merge of the pull request, so that requirement does not count as removed

#### Scenario: Malformed scope declaration
- **WHEN** the latest intake-ready Spec scope line is empty or does not identify an own change
- **THEN** the check fails with an error instead of accepting the task as legacy

#### Scenario: A renamed requirement is also modified in a delta
- **WHEN** an own change renames an existing requirement and modifies it under the new name
- **THEN** authorization to rename the original requirement does not authorize modifying it
- **AND** modification authorization is checked against the original requirement name

#### Scenario: A foreign change is rewritten while archived
- **WHEN** a foreign change is archived with altered file contents
- **THEN** both archive and edit authorization are required for that change

#### Scenario: Text is inserted into an existing requirement
- **WHEN** a pull request adds a sentence, scenario, or scenario step inside a requirement already present in main
- **THEN** matching modify authorization for that existing requirement is required
- **AND** adding a separate new requirement remains allowed without authorization

#### Scenario: An active foreign change is edited while copied to archive
- **WHEN** a foreign change is copied unchanged to archive while its active source is modified
- **THEN** both archive and edit authorization are required for that change

#### Scenario: A previous foreign archive is changed while another is created
- **WHEN** a pull request edits or removes an existing foreign archive and creates a new archive copy of the same change
- **THEN** archive authorization for the new copy does not authorize editing the previous archive

#### Scenario: Chained requirement renames retain their original authorization
- **WHEN** an own delta renames an existing requirement through intermediate names and modifies or removes it
- **THEN** the operation requires authorization for the original requirement in main
- **AND** cyclic or ambiguous rename mappings fail the check

#### Scenario: A new requirement takes an existing scenario
- **WHEN** an inserted requirement heading moves existing scenario lines out of a requirement that remains in the specification
- **THEN** the check requires modify authorization for that existing requirement

#### Scenario: Reusing a renamed requirement's former name
- **WHEN** an own delta renames an existing requirement and another requirement takes its former name
- **THEN** each rename remains authorized against its own original requirement in main
- **AND** modifying or removing the first requirement under its new name requires permission for that original requirement

#### Scenario: A requirement's text moves under another existing requirement
- **WHEN** a pull request deletes or moves the heading of an existing requirement so that some of its text or scenarios fall under another requirement already present in main
- **THEN** authorization to remove or modify the requirement whose heading changed does not cover the change
- **AND** modify authorization for the requirement that absorbs the text is required

#### Scenario: Scope declaration names its own change ambiguously
- **WHEN** the latest intake-ready Spec scope line names no change or more than one change inside its own(...) part, or names a change outside it
- **THEN** the check fails with an error instead of treating any other word as the own change

#### Scenario: An existing archive shares the own change name
- **WHEN** a pull request edits an archive that already exists in main under the same change name as the task's own change
- **THEN** the archive is treated as a foreign change and edit authorization is required

#### Scenario: A new capability differs from an existing one only by letter case or Unicode form
- **WHEN** a pull request adds a capability directory whose name equals an existing or another added capability after case folding and Unicode normalization
- **THEN** the check fails with an error instead of treating it as a new capability
- **AND** the same applies when a delta in the task's own change names a capability that differs from an existing one only by letter case or Unicode form

#### Scenario: Branch names cannot select an unavailable or closed task
- **WHEN** the task branch names a nonexistent task or a task in Done or Canceled
- **THEN** the check exits with failure and an actionable error even if no Spec scope line exists

#### Scenario: Missing scope is not proof of legacy status
- **WHEN** a task without Spec scope was created at or after 2026-10-22T21:02:26Z, or has no trusted intake-ready comment
- **THEN** the check exits with failure instead of granting a legacy exception

#### Scenario: Grants expire outside the review lifecycle
- **WHEN** a task outside Review, Supervise, and Merge contains Dan's authorization block
- **THEN** the block grants no permission to modify existing requirements or foreign changes
- **AND** additions and edits of the declared own change that need no grant remain permitted
- **AND** a fresh invocation after the task enters Review, Supervise, or Merge evaluates its grants

#### Scenario: Offline task metadata
- **WHEN** local verification supplies a trusted export containing the issue metadata and complete comment activity
- **THEN** the same existence, creation date, closed-state, scope, and grant-lifetime rules apply
- **AND** a comments-only array or metadata naming a different task fails with an actionable error

#### Scenario: Pull request comparison
- **WHEN** pull_request_target requests authorization
- **THEN** the checker compares main with GitHub's test merge of the pull request

#### Scenario: Merge queue requests the required check
- **WHEN** GitHub sends merge_group checks_requested for queued pull requests
- **THEN** the spec-change job reports success without reading pull_request fields, fetching candidate trees, downloading checkers, or accessing the task credential
- **AND** PR authorization still runs on pull_request_target and fails for unauthorized specification changes

### Requirement: macOS releases require Developer ID and accepted notarization
**ID**: release-process-macos-releases-require-developer-id-and-accepted-notarization
The macOS release helper SHALL require macOS and Apple signing credentials, sign and verify both executables with Developer ID, hardened runtime and a secure timestamp, and require Accepted notarization before producing distributable artifacts. CI SHALL use a temporary keychain and remove it even on failure.

#### Scenario: Signed bytes are published
- **WHEN** both macOS executables are signed and notarization is Accepted
- **THEN** the CDN and GitHub archives contain those exact signed executable bytes and checksums describe the completed archives

#### Scenario: Missing Apple credentials
- **WHEN** a manual macOS release helper invocation lacks its identity or notary profile
- **THEN** it fails before building or publishing

#### Scenario: Upload previously completed macOS builds
- **WHEN** upload-only receives completed macOS CDN layouts
- **THEN** it checks their versions and checksums and uploads them without requiring Apple credentials

#### Scenario: Signing and notarization configuration
- **WHEN** a macOS release is signed
- **THEN** a Developer ID Application identity and a notarytool keychain profile are required before signing
- **AND** both signed executables are submitted together in a ZIP to Apple

#### Scenario: Signing or notarization fails
- **WHEN** signing or signature verification fails, or notarization fails, returns malformed output or a status other than Accepted
- **THEN** no distributable archive or new latest pointer is produced or published

#### Scenario: CI imports Apple credentials
- **WHEN** CI releases macOS binaries
- **THEN** the build job has no environment or Apple secrets and uploads unsigned binaries with SHA-256 checksums
- **AND** a separate clean sign-macos runner downloads and verifies those checksums before importing Apple credentials from the apple-signing environment
- **AND** the signing job performs no checkout or build, imports a non-exportable private key, signs and notarizes the binaries, and uploads signed artifacts only after Accepted notarization
- **AND** notarization uses an App Store Connect API key from the apple-signing environment, not an Apple ID password; its key file is deleted right after it is stored in the keychain and again on failure
- **AND** the keychain is removed even on failure, without exporting its path, identity or notary profile through GITHUB_ENV
- **AND** a separate packaging job consumes only signed macOS artifacts for GitHub and CDN publication

### Requirement: Release pull requests enforce upstream first
**ID**: release-process-release-pull-requests-enforce-upstream-first
Pull requests into `release/**` SHALL report a `release-upstream` check. Each
commit introduced relative to the target branch SHALL be reachable from main or
match a non-merge commit in main by stable Git patch identity. No author or source branch SHALL be exempt. The check SHALL execute main's trusted code, treat candidate
objects only as data and fail closed on missing history.

**Verified by**: `release::release_upstream_checks_real_git_histories` (runs
`scripts/test_release_upstream.py`), `release::release_upstream_workflow_is_trusted`.

#### Scenario: Direct release fix
- **WHEN** a PR into `release/0.3` contains a patch absent from main
- **THEN** `release-upstream` fails and identifies the commit to land in main first

#### Scenario: Unsupported commits
- **WHEN** a proposed merge or empty commit is not reachable from main
- **THEN** the check fails, identifies the commit and instructs the author to land the change in main first

#### Scenario: Cherry-picked upstream fixes
- **WHEN** every proposed commit is in main or is a patch-equivalent cherry-pick from main, even with a different SHA and without a trailer
- **THEN** the check succeeds

#### Scenario: Mixed and forged commits
- **WHEN** a PR contains an upstream cherry-pick followed by a novel patch, or a novel patch with a forged cherry-pick trailer
- **THEN** the check fails for the novel patch

#### Scenario: Automation follows upstream first
- **WHEN** an automation-authored pull request proposes a patch absent from main
- **THEN** the normal upstream checks fail for that patch

#### Scenario: Incomplete or stale snapshots
- **WHEN** Git history is missing or shallow, or fetched base and head do not match the event
- **THEN** the check fails rather than authorizing the PR

### Requirement: CI scans secrets in the checked commit's history only
**ID**: release-process-ci-scans-secrets-in-the-checked-commit-s-history-only
The CI gitleaks gate SHALL scan `pull_request.base.sha..HEAD` for pull requests into `main` or `release/**` (the test merge), and `merge_group.base_sha..HEAD` for merge queue groups: only commits reachable from HEAD but not the event's base. For pushes to `release/**`, nightly runs on `main` and manual runs, it SHALL scan the whole history of `HEAD`. No scan SHALL include another branch merely because checkout fetched it.

**Verified by**: `release::ci_runs_every_gate_of_agents_md` (static: `.github/workflows/ci.yml`).

#### Scenario: Pull request scans new commits
- **WHEN** a pull request into `main` or `release/**` runs CI
- **THEN** gitleaks scans `pull_request.base.sha..HEAD`, including the test merge and all commits introduced by the pull request
- **AND** findings reachable only from the base do not fail this gate

#### Scenario: Merge queue scans the group's new commits
- **WHEN** a merge queue group runs CI
- **THEN** gitleaks scans `merge_group.base_sha..HEAD`, including all commits introduced by the group
- **AND** findings reachable only from the group's base do not fail this gate

#### Scenario: A leak on another pull request branch
- **WHEN** a commit with a gitleaks finding exists only on an unmerged pull request branch and the merge queue checks a group for `main`
- **THEN** the gitleaks job excludes that branch and passes

#### Scenario: A leak in the checked history
- **WHEN** a pull request or merge queue group introduces a commit with a gitleaks finding, even if a later commit removes the secret
- **THEN** the gitleaks job fails

#### Scenario: Periodic and manual full-history scans
- **WHEN** the nightly or manual CI run checks `main`
- **THEN** gitleaks scans the whole history reachable from `HEAD` and fails on a finding anywhere in that history

#### Scenario: Release push preserves full-history coverage
- **WHEN** a commit is pushed to `release/**`
- **THEN** gitleaks scans the whole history reachable from that commit and fails on a finding anywhere in that history

### Requirement: A release tag builds and attaches the binaries
**ID**: release-process-a-release-tag-builds-and-attaches-the-binaries
A push of the owner-created stable tag `vX.Y.Z` SHALL create a GitHub release with `tilrd` and `tilr` archives and checksums for every enabled target. Native builds SHALL have their version checked against the tag and commit. macOS builds SHALL be Developer ID signed and accepted by Apple notarization before packaging.

**Verified by**: `release::a_release_builds_and_packages_every_target` (static: `.github/workflows/release.yml`, `scripts/package.sh`).

#### Scenario: Release v0.2.0
- **WHEN** stable tag `v0.2.0` is pushed from the history of `release/0.2`
- **THEN** tag `v0.2.0` has a GitHub release with one `tilr-v0.2.0-<target>.tar.gz` and checksum per target, each binary saying `0.2.0-<commit>`

#### Scenario: Apple rejects a build
- **WHEN** signing, signature verification or notarization fails for either macOS target
- **THEN** the release workflow fails and neither GitHub assets nor CDN latest pointers are published by the release workflow

#### Scenario: Release target selection and packaging
- **WHEN** the release build matrix runs
- **THEN** it builds `aarch64-apple-darwin` and cross-compiles `x86_64-apple-darwin` on macOS, and builds `x86_64-unknown-linux-gnu` plus `aarch64-unknown-linux-gnu` only with `RELEASE_LINUX_ARM64=true`
- **AND** Linux platforms are built through `scripts/release.sh`, while macOS compilation, signing and packaging run in separate jobs
- **AND** `scripts/package.sh` attaches `tilr-<tag>-<target>.tar.gz` containing `tilrd`, `tilr`, licenses and README with its `.sha256`

#### Scenario: Stable tag outside the release line
- **WHEN** `v0.3.0` points outside the history of `release/0.3`, or that branch is missing
- **THEN** the shared workflow refuses before creating a release or building and publishing assets

#### Scenario: Version source
- **WHEN** a stable or candidate tag is built
- **THEN** checkout selects the tag and `TILR_BUILD_VERSION` is its version without `v`
- **AND** CI refuses a numeric tag version lower than the workspace Cargo version before compilation; Cargo files remain unchanged

#### Scenario: Stable notes
- **WHEN** a stable tag release is created
- **THEN** GitHub generates release notes from the highest previous stable tag on the line, or the highest previous stable tag overall when the line has none
- **AND** the first release omits the baseline; no tracked changelog is generated

### Requirement: Pull requests run the quick test tier
**ID**: release-process-pull-requests-run-the-quick-test-tier
On a pull request CI SHALL keep its job names, so the required checks of `main` report: `test (ubuntu-latest)` SHALL run the nextest profile `quick` of `.config/nextest.toml` (every test but the listed slow ones) and `test (macos-15)` SHALL skip its steps and succeed. Every other event SHALL run every test on Linux and macOS 15. Each test the `quick` profile leaves out SHALL exist.

**Verified by**: `release::ci_runs_every_gate_of_agents_md`, `release::the_quick_profile_skips_only_existing_tests` (static: `.github/workflows/ci.yml`, `.config/nextest.toml`).

#### Scenario: A pull request
- **WHEN** a pull request into `main` is opened or updated
- **THEN** `test (ubuntu-latest)` runs the tests with `NEXTEST_PROFILE=quick` and `test (macos-15)` reports success without building

#### Scenario: The merge queue
- **WHEN** the merge queue checks a group for `main`
- **THEN** both test jobs run every test with failpoints

#### Scenario: A renamed slow test
- **WHEN** a test the `quick` profile leaves out is renamed or removed
- **THEN** `release::the_quick_profile_skips_only_existing_tests` fails

### Requirement: CI restores build tools from a cache
**ID**: release-process-ci-restores-build-tools-from-a-cache
CI jobs that need Zig, protoc or cargo-nextest SHALL cache the directory `scripts/install-tools.sh` installs into, keyed by the runner's OS and architecture and the script's hash, and SHALL run the script only when the cache misses; a change of a pinned version or checksum SHALL change the key.

**Verified by**: `release::build_tools_are_pinned_by_checksum_and_used_everywhere` (static: `.github/workflows/ci.yml`).

#### Scenario: Warm cache
- **WHEN** a run finds the cache for the current `scripts/install-tools.sh`
- **THEN** it restores the tools and skips the download

#### Scenario: A bumped tool
- **WHEN** a pinned version or checksum in `scripts/install-tools.sh` changes
- **THEN** the cache misses and the script downloads and checks the tools again

### Requirement: A nightly run checks main in full
**ID**: release-process-a-nightly-run-checks-main-in-full
CI SHALL run on `main` every night and on a manual run with the full tier and SHALL also run the black-box tests of `itests/` (`itests/dt` on a local Dagger engine, the Dagger CLI downloaded at the module's engine version and checked against a pinned SHA-256); the itests job SHALL NOT run on other events.

**Verified by**: `release::ci_runs_every_gate_of_agents_md` (static: `.github/workflows/ci.yml`).

#### Scenario: The nightly run
- **WHEN** the schedule fires
- **THEN** CI runs on `main` with every test on Linux and macOS 15 and the itests job

### Requirement: Direct terminal screen erase
**ID**: release-process-direct-terminal-screen-erase

The screen backend SHALL expose an erase operation that clears the active screen, moves the cursor to absolute cell (0,0), and optionally removes its scrollback. It SHALL call the native terminal API without feeding bytes through the program parser or writing to the PTY. It SHALL preserve terminal modes, scrolling margins, current rendition and incomplete program sequences.

#### Scenario: Erase between program sequence chunks
- **WHEN** erase is called between fixed chunks of CSI, OSC or DCS output
- **THEN** the remaining chunk completes the original command and the next printable character has the intended rendition without literal command fragments
- **AND** no PTY bytes are emitted by erase

#### Scenario: Origin mode and scrolling region
- **WHEN** erase is called with origin mode and nondefault scrolling margins
- **THEN** the next printable character starts at absolute (0,0)
- **AND** subsequent program cursor addressing and scrolling still use the original mode and margins

#### Scenario: History policy
- **WHEN** erase is called with history deletion disabled or enabled
- **THEN** existing scrollback is respectively preserved or removed, and all active screen cells are erased

### Requirement: Linux image build progress is visible
**ID**: release-process-linux-image-build-progress-is-visible

`scripts/linux.sh` SHALL show Docker image build progress on standard error, preserving standard output for the command run in the container.

#### Scenario: Docker emits build progress
- **WHEN** Docker emits image build progress
- **THEN** the wrapper sends the progress to standard error
- **AND** Docker build output is absent from the container command's standard output stream

## Notes

- Release scripts and workflow contracts are covered by `crates/tilrd/tests/release.rs`; workflow checks inspect source text and do not execute GitHub Actions.
- CI, release-please (`release-please-config.json`, `.release-please-manifest.json`), `deny.toml`, `scripts/package.sh` and `scripts/install-tools.sh` came to this branch with the merge of `main` (47a8557), ported to the `tilrd` / `tilr` names; the archive layout is 2a8b425.
- The `failpoints` feature is never enabled by the release scripts; a release has none of the fault injection points.
