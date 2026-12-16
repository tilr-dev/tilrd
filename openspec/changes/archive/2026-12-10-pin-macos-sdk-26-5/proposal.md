## Why

On 2026-12-10, the installed Command Line Tools lacked the previously pinned SDK, so tilrd could no longer build from source. Check installed SDKs with `ls /Library/Developer/CommandLineTools/SDKs`. The pin also never reached Zig: Zig 0.15.2 asks `xcrun --sdk macosx --show-sdk-path` for the SDK, ignores `SDKROOT` and fails to build libc++ with the default macOS 27.x SDK.

## What Changes

- Local macOS builds (`.cargo/config.toml`, `scripts/build-ghostty-vt.sh`, the Zig installer preflight) select the Command Line Tools macOS 26.5 SDK by default.
- A checked-in `xcrun` wrapper goes first on Zig's `PATH` in the `libghostty-vt-sys` build script and the shared Ghostty builder; it answers Zig's SDK query with `SDKROOT`.
- CI and release runners keep Xcode 16.3's macOS SDK through the `SDKROOT` override, which the wrapper now makes effective.

## Impact

- Affected specs: release-process.
- Affected code: Cargo configuration, vendored `libghostty-vt-sys` build script, Ghostty and tool installer scripts, their tests, README and AGENTS.md.
