#!/bin/sh
# One entry point for local development and CI. Run from any directory.
set -eu
# Resolve symlink chains on both macOS and Linux without requiring readlink -f.
script=$(python3 -I -c 'import os, sys; print(os.path.realpath(sys.argv[1]))' "$0")
cd "$(dirname "$script")/.."

python3 -B tools/style/check_style.py
python3 -B tools/style/test_style.py
python3 -B -m unittest discover -s tools/native

python3 -B tools/migrations/check_migrations.py
python3 -B tools/migrations/test_migrations.py

mkdir -p target/ci
cargo metadata --locked --format-version 1 --all-features > target/ci/metadata.json
python3 -B tools/architecture/check_arch.py --metadata target/ci/metadata.json
python3 -B tools/architecture/check_arch.py --self-test
python3 -B tools/architecture/test_cargo.py

cargo fmt --all -- --check
cargo clippy --workspace --locked --all-targets -- -D warnings
cargo test --workspace --locked
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --locked --no-deps

# The independent workspace may compose the runtime with real adapters.
cargo fmt --manifest-path tests/Cargo.toml --all -- --check
cargo clippy --manifest-path tests/Cargo.toml --workspace --locked --all-targets -- -D warnings
cargo test --manifest-path tests/Cargo.toml --workspace --locked
