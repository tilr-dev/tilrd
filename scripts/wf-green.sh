#!/bin/sh
# Run from the exported candidate root inside the Dagger Linux environment.
set -eu

# Scan before any build or SDK tool writes into the tree.
gitleaks dir --redact --no-banner --exit-code 1 .
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo clippy --workspace --all-targets --features tilrd/failpoints --locked -- -D warnings
cargo build -p tilrd -p tilr-driver --locked
PATH="${CARGO_TARGET_DIR:-$PWD/target}/debug:$PATH" uv run --no-project python3 -m unittest discover -s itests/tests -v
TILRD="${CARGO_TARGET_DIR:-$PWD/target}/debug/tilrd" scripts/sdk-check.sh
cargo nextest run --workspace --features tilrd/failpoints --locked
cargo +1.99 check --workspace --all-targets --features tilrd/failpoints --locked
cargo deny --locked check
