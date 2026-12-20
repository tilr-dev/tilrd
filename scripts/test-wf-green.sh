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

    # A test outside test_dt.py must also block promotion.
    echo 'pub fn clean() {}' > src/lib.rs
    mkdir -p driver/src itests/tests
    printf '\n[workspace]\nmembers = ["driver"]\n' >> Cargo.toml
    printf '[package]\nname = "tilr-driver"\nversion = "0.1.0"\n' > driver/Cargo.toml
    echo 'fn main() {}' > driver/src/main.rs
    cargo generate-lockfile
    cat > itests/tests/test_gate.py <<'PYTHON'
import unittest

class GateTest(unittest.TestCase):
    def test_failure(self):
        self.fail("discovered gate failure")
PYTHON
    if "$gate" >gate.log 2>&1 || ! grep -q '^AssertionError: discovered gate failure' gate.log ||
        ! grep -q '^Ran 1 test ' gate.log || [ "$(tail -n 1 gate.log)" != "FAILED (failures=1)" ]; then
        cat gate.log >&2
        echo "expected a fatal harness unit test failure" >&2
        exit 1
    fi
    echo "Harness unit test failure rejected"
)
