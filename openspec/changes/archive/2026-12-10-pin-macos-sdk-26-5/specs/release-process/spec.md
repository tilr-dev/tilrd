## MODIFIED Requirements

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
