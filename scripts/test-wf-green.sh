#!/bin/sh
# Exercise the real gate with a tiny workspace, without changing the checkout.
set -eu
gate=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd -P)/wf-green.sh
fixture=$(mktemp -d)
trap 'rm -rf -- "$fixture"' EXIT
(
    cd "$fixture"
    export CARGO_TARGET_DIR="$PWD/target"
    mkdir src
    cat > Cargo.toml <<'TOML'
[package]
name = "tilrd"
version = "0.1.0"
edition = "2021"

[features]
failpoints = []
TOML
    for feature in default failpoints; do
        if [ "$feature" = failpoints ]; then
            echo '#[cfg(feature = "failpoints")]'
        else
            echo '#[cfg(not(feature = "failpoints"))]'
        fi > src/lib.rs
        cat >> src/lib.rs <<'RUST'
#[cfg(target_os = "linux")]
pub fn linux_only(value: u32) -> u32 {
    value + 0
}
RUST
        cargo generate-lockfile
        # A normal warning must become an error in the corresponding clippy pass.
        if "$gate" >gate.log 2>&1 || ! grep -q 'error: this operation has no effect' gate.log ||
            ! grep -q 'clippy::identity_op' gate.log; then
            cat gate.log >&2
            echo "expected a fatal Linux clippy warning ($feature)" >&2
            exit 1
        fi
        echo "Linux clippy warning rejected ($feature)"
    done
)
