#!/bin/sh
# One entry point for local development and CI. Run from any directory.
set -eu
# Resolve symlink chains on both macOS and Linux without requiring readlink -f.
script=$(python3 -I -c 'import pathlib, sys; print(pathlib.Path(sys.argv[1]).resolve().as_posix())' "$0")
cd "$(dirname "$script")/.."

if [ "${1-}" = baseline ]; then
    shift
    exec python3 -B -m bench.baseline.run "$@"
fi
if [ "${1-}" = native ]; then
    shift
    exec python3 -B tools/native/check.py "$@"
fi
if [ "${1-}" = platform ]; then
    shift
    exec python3 -B tools/network/platforms.py "$@"
fi
if [ "${1-}" = network ]; then
    shift
    exec python3 -B tools/native/network.py "$@"
fi
if [ "$#" -ne 0 ]; then
    echo 'usage: ./tools/check.sh [native [--release] [--sanitizer address|undefined]]' >&2
    echo '       ./tools/check.sh network {discovery [--sanitizer address|undefined],capacity,contention [--verification | --upload-hits],playback [--rounds 1..100]}' >&2
    echo '       ./tools/check.sh network playback --hot-v1 {prepare | preflight|run [--prior-mib MiB]}' >&2
    echo '       ./tools/check.sh network mixed {duplex,playback} {owner,pump,wait}' >&2
    echo '       ./tools/check.sh network throughput [--source-quota uncapped|upload-only|bidirectional | --seeding paired|bare|managed|receivers | --pressure owner|pump [--reuse-slots]]' >&2
    echo '       ./tools/check.sh baseline {preflight,groups,files [--images-only],calibrate,session,wan,writeback,managed-writeback}' >&2
    echo '       ./tools/check.sh platform TARGET [--exercise]' >&2
    echo '       ./tools/check.sh network wan [--release] [--unshaped]' >&2
    exit 2
fi

python3 -B tools/style/check_style.py
python3 -B tools/style/test_style.py
python3 -B tools/documents/check_documents.py
python3 -B tools/documents/test_documents.py
python3 -B -m unittest discover -s tools/native
python3 -B -m unittest discover -s tools/network
python3 -B -m unittest discover -s bench/baseline
# Each fixture has its own check.py. Isolate import caches between suites.
for suite in bench/network/*/; do
    python3 -B -m unittest discover -s "$suite"
done

python3 -B tools/formats/check_sources.py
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
