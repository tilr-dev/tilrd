## MODIFIED Requirements

### Requirement: Linux binaries are built in a Debian 12 container
**ID**: release-process-linux-binaries-are-built-in-a-debian-12-container
`scripts/linux-build.sh` SHALL run `cargo build --release -p tilrd -p tilr` (no `failpoints`) via `scripts/linux.sh` in the image from `scripts/linux.Dockerfile` (`rust:1.99-bookworm` pinned by digest: glibc 2.36, `protobuf-compiler`, Zig 0.15.2 and cargo-nextest 0.9.149 from `scripts/install-tools.sh`) for `TILR_LINUX_PLATFORM` (default: host architecture), passing `TILR_BUILD_VERSION` and `TILR_BUILD_COMMIT`, and copy them to `dist/linux-<arch>/tilrd` and `dist/linux-<arch>/tilr`.

**Verified by**: `release::the_linux_build_runs_in_the_pinned_debian_12_image` (static: `scripts/linux.Dockerfile` and `scripts/linux-build.sh`).

#### Scenario: amd64 from another machine
- **WHEN** `TILR_LINUX_PLATFORM=linux/amd64 scripts/linux-build.sh` runs
- **THEN** `dist/linux-x86_64/tilrd` and `dist/linux-x86_64/tilr` are written

### Requirement: The Linux dev container builds with line-tables-only debuginfo
**ID**: release-process-the-linux-dev-container-builds-with-line-tables-only-debuginfo
`scripts/linux.sh` SHALL pass `CARGO_PROFILE_DEV_DEBUG` into its container, `line-tables-only` unless the host's environment sets `CARGO_PROFILE_DEV_DEBUG`, in which case that value SHALL be passed instead, so by default the dev and test profile built there carries the same debuginfo as on a host whose cargo configuration sets `[profile.dev] debug = "line-tables-only"`, which the container does not see. Release builds SHALL be unaffected.

**Verified by**: `release::the_linux_dev_container_builds_with_line_tables_only_debuginfo` (static: `scripts/linux.sh`).

#### Scenario: Tests in the container
- **WHEN** `scripts/linux.sh` runs its default command (`cargo nextest run --workspace --features tilrd/failpoints --locked`) or runs `cargo build` in the dev profile
- **THEN** cargo in the container sees `CARGO_PROFILE_DEV_DEBUG=line-tables-only` and builds `target/debug/tilrd` with line tables only, not full debuginfo

#### Scenario: Override from the host
- **WHEN** `CARGO_PROFILE_DEV_DEBUG=full scripts/linux.sh cargo build -p tilrd` runs
- **THEN** cargo in the container sees `CARGO_PROFILE_DEV_DEBUG=full` and builds `target/debug/tilrd` with full debuginfo
