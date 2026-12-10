## 1. macOS SDK selection

- [x] 1.1 Select the Command Line Tools macOS 26.5 SDK in `.cargo/config.toml`, `scripts/build-ghostty-vt.sh` and the Zig installer preflight.
- [x] 1.2 Put the checked-in `xcrun` wrapper first on Zig's `PATH` in the vendored build script and the shared Ghostty builder.
- [x] 1.3 Cover the defaults, the wrapper and the installer preflight in `scripts/test-macos-sdk.sh` and `scripts/test-ghostty-vt.py`.
- [x] 1.4 Update README and AGENTS.md; keep CI on Xcode 16.3's macOS 15.4 SDK.
