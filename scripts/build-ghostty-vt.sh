#!/usr/bin/env bash
# Print the completed shared prefix on stdout; build diagnostics go to stderr.
set -euo pipefail

# Keep in sync with libghostty-vt-sys 0.2.2 build.rs and the Cargo SDK defaults.
revision=a887df42c56f6de86c0fe6da9c4eeca37931e083
script_dir=$(cd "$(dirname "$0")" && pwd -P)
patch=$script_dir/../vendor/ghostty/direct-erase.patch
patch_id=$(git hash-object "$patch")
host=$(uname -s)
arch=$(uname -m)
zig_version=$(zig version)
sdk=none
developer=none
if [[ "$host" == Darwin ]]; then
    export DEVELOPER_DIR=${DEVELOPER_DIR:-/Library/Developer/CommandLineTools}
    export SDKROOT=${SDKROOT:-/Library/Developer/CommandLineTools/SDKs/MacOSX26.5.sdk}
    [[ -d "$SDKROOT" ]] || { echo "Missing SDK: $SDKROOT; set DEVELOPER_DIR and SDKROOT to the macOS 26.5 SDK." >&2; exit 1; }
    sdk=$(cd "$SDKROOT" && pwd -P)
    developer=$DEVELOPER_DIR
    # Zig takes the SDK from xcrun, not SDKROOT; the wrapper answers with SDKROOT.
    export PATH="$script_dir/../vendor/ghostty/sdkroot:$PATH"
fi
cache=${TILR_GHOSTTY_VT_CACHE:-$HOME/.cache/tilr/ghostty-vt}
mkdir -p "$cache"
cache=$(cd "$cache" && pwd -P)
key=$(printf '%s\n' "$revision" "$patch_id" "$zig_version" "$host" "$arch" "$sdk" "$developer" ReleaseFast baseline | git hash-object --stdin)
prefix=$cache/$revision/$key
shopt -s nullglob
leftovers=("${prefix}".tmp.*)
if [[ -f "$prefix/.complete" && ! -e "${prefix}.lock" && ${#leftovers[@]} == 0 ]]; then
    printf '%s\n' "$prefix"
    exit 0
fi
mkdir -p "$(dirname "$prefix")"
if [[ "${TILR_GHOSTTY_VT_LOCKED_PREFIX:-}" != "$prefix" ]]; then
    script_dir=$(cd "$(dirname "$0")" && pwd -P)
    exec python3 "$script_dir/ghostty-vt-lock.py" "$prefix" "$script_dir/build-ghostty-vt.sh"
fi
lock=${prefix}.lock
if [[ -d "$lock" ]]; then
    owner=
    [[ ! -f "$lock/pid" ]] || read -r owner < "$lock/pid" || true
    if [[ "$owner" =~ ^[1-9][0-9]*$ ]] && kill -0 "$owner" 2>/dev/null; then
        echo "Build already in progress: $lock; rerun after it finishes." >&2
        exit 1
    fi
fi
# The advisory guard serializes reclamation, including locks without a PID.
rm -rf "$lock"
mkdir "$lock"
work=
trap 'rm -rf "$work" "$lock"' EXIT
printf '%s\n' "$$" > "$lock/pid"
rm -rf "${prefix}".tmp.*
if [[ -f "$prefix/.complete" ]]; then
    printf '%s\n' "$prefix"
    exit 0
fi
work=$(mktemp -d "${prefix}.tmp.XXXXXX")
{
    git init -q "$work/source"
    git -C "$work/source" remote add origin https://github.com/ghostty-org/ghostty.git
    git -C "$work/source" fetch --depth 1 origin "$revision"
    git -C "$work/source" checkout --detach FETCH_HEAD
    git -C "$work/source" apply "$patch"
    cd "$work/source"
    zig build -Demit-lib-vt=true -Doptimize=ReleaseFast -Dcpu=baseline \
        -Demit-xcframework=false -Dapp-runtime=none --prefix "$work/install" --cache-dir "$work/zig-cache"
    test -f "$work/install/lib/libghostty-vt.a"
    test -f "$work/install/share/pkgconfig/libghostty-vt-static.pc"
    # Upstream embeds the temporary install prefix. Make the package relocatable.
    pc=$work/install/share/pkgconfig/libghostty-vt-static.pc
    sed 's|^prefix=.*|prefix=${pcfiledir}/../..|' "$pc" > "$pc.new"
    mv "$pc.new" "$pc"
    mv "$pc" "$work/install/share/pkgconfig/libghostty-vt-static-tilr-erase-v1.pc"
    touch "$work/install/.complete"
    rm -rf "$prefix"
    mv "$work/install" "$prefix"
} >&2
printf '%s\n' "$prefix"
