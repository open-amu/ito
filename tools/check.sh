#!/bin/sh
# One entry point for local development and CI. Run from any directory.
set -eu
cd "$(dirname "$0")/.."

mkdir -p target/ci
cargo metadata --locked --format-version 1 --all-features > target/ci/metadata.json
python3 -B tools/architecture/check_arch.py --metadata target/ci/metadata.json
python3 -B tools/architecture/check_arch.py --self-test
python3 -B tools/architecture/test_cargo.py

cargo fmt --all -- --check
cargo clippy --workspace --locked --all-targets -- -D warnings
cargo test --workspace --locked
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --locked --no-deps
