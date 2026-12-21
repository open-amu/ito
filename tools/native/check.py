"""Run one offline native build in its own target directory and audit its consumers."""

import argparse
import json
import os
import subprocess
import sys
from pathlib import Path

from compilation import audit as audit_compilation
from sources import ROOT, require
from verify import verify


def artifacts(messages: list[dict]) -> tuple[Path, Path]:
    """Use this Cargo invocation's output, never a stale directory from a glob."""
    probes = [item for item in messages if item["reason"] == "compiler-artifact"
              and item["target"]["kind"] == ["example"] and item["target"]["name"] == "abi"]
    require(len(probes) == 1 and probes[0]["features"] == ["native"],
            "missing probe or unexpected Cargo features")
    probe = probes[0]
    return Path(probe["executable"]).resolve(strict=True), archive(messages, probe["package_id"])


def contract_artifacts(messages: list[dict], name: str, *, kind: str = "test") -> tuple[Path, Path]:
    """The separate contracts workspace may have its own build script output."""
    require(kind in ("test", "bench"), "unexpected contract target kind")
    products = [item for item in messages if item["reason"] == "compiler-artifact"]
    tests = [item for item in products if item["target"]["kind"] == [kind]
             and item["target"]["name"] == name]
    bridges = [item for item in products if item["target"]["kind"] == ["lib"]
               and item["target"]["name"] == "ito_lt_sys"]
    require(len(tests) == 1 and len(bridges) == 1 and bridges[0]["features"] == ["native"],
            "missing managed contract or mismatched native feature set")
    return Path(tests[0]["executable"]).resolve(strict=True), archive(messages, bridges[0]["package_id"])


def archive(messages: list[dict], package_id: str) -> Path:
    builds = [item for item in messages if item["reason"] == "build-script-executed"
              and item["package_id"] == package_id]
    require(len(builds) == 1, "missing native build script output")
    build = builds[0]
    require([link for link in build["linked_libs"] if link.startswith("static=")]
            == ["static=ito_lt", "static=torrent-rasterbar"], "unexpected static libraries")
    paths = build["linked_paths"]
    require(len(paths) == 1 and paths[0].startswith("native="), "unexpected native search paths")
    lib = Path(paths[0].removeprefix("native=")).resolve(strict=True)
    require(lib.name == "lib" and lib.is_relative_to(Path(build["out_dir"]).resolve(strict=True)),
            "native archive outside Cargo output")
    return lib.parent


def capture(*args: str) -> str:
    return subprocess.check_output(args, text=True)


def run(*args: str) -> None:
    subprocess.run(args, check=True)


def prepare(release: bool, sanitizer: str) -> str:
    """Verify the pins and select a single isolated, offline host build."""
    verify()
    # CMake's test targets must have the same include search path as build.rs.
    for name in ("CMAKE_PREFIX_PATH", "CMAKE_TOOLCHAIN_FILE", "CMAKE_PROJECT_INCLUDE",
                 "CFLAGS", "CXXFLAGS", "CPATH", "CPLUS_INCLUDE_PATH", "C_INCLUDE_PATH", "LDFLAGS"):
        os.environ.pop(name, None)
    host = next(line.split()[1] for line in capture("rustc", "-vV").splitlines()
                if line.startswith("host: "))
    profile = "release" if release else "debug"
    output = ROOT / "target/native" / host / profile / (sanitizer or "plain")
    os.environ.update(
        CARGO_NET_OFFLINE="true", CARGO_TARGET_DIR=str(output), ITO_LT_SANITIZER=sanitizer,
        ASAN_OPTIONS="detect_leaks=1:halt_on_error=1",
        UBSAN_OPTIONS="halt_on_error=1:print_stacktrace=1",
    )
    if sanitizer == "address":
        target = host.upper().replace("-", "_")
        os.environ[f"CARGO_TARGET_{target}_LINKER"] = str(ROOT / "tools/native/link-address.sh")
    os.environ.setdefault("CARGO_BUILD_JOBS", "2" if sanitizer else "4")
    return host


def check(release: bool, sanitizer: str) -> None:
    host = prepare(release, sanitizer)
    common = ["--locked", "--offline", "--target", host, "--no-default-features",
              "--features", "native"]
    if release:
        common.append("--release")
    options = [*common, "-p", "ito-lt-sys"]
    driver = [*common, "-p", "ito-libtorrent"]
    contracts = [*common, "--manifest-path", "tests/Cargo.toml",
                 "--test", "libtorrent", "--test", "libtorrent_peer"]
    # Keep compilation of the actual probe independent of clippy's artifact tree.
    if not release and not sanitizer:
        run("cargo", "clippy", *options, "--all-targets", "--", "-D", "warnings")
        os.environ["RUSTDOCFLAGS"] = "-D warnings"
        run("cargo", "doc", *options, "--no-deps")
        run("cargo", "clippy", *driver, "--all-targets", "--", "-D", "warnings")
        run("cargo", "doc", *driver, "--no-deps")
        run("cargo", "clippy", *contracts, "--", "-D", "warnings")
    report = capture("cargo", "build", *options, "--example", "abi",
                     "--message-format=json-render-diagnostics")
    probe, build = artifacts([json.loads(line) for line in report.splitlines()])
    audit_compilation(build, sanitizer)
    run("cmake", "--build", str(build), "--target", "ito_lt_checks",
        "--parallel", os.environ["CARGO_BUILD_JOBS"])
    audit = [sys.executable, "-B", "tools/native/linkage.py"]
    if sanitizer:
        audit.extend(["--sanitizer", sanitizer])
    run(*audit, str(probe))
    run(*audit, str(build / "tests/native/ito_lt_archive"))
    for executable in ("probe_seed", "probe_client", "probe_address"):
        run(*audit, "--peer", str(build / "probe" / executable))
    run(str(probe))
    run("ctest", "--test-dir", str(build), "--output-on-failure", "--no-tests=error",
        "--parallel", "3")
    report = capture("cargo", "test", *contracts, "--no-run",
                     "--message-format=json-render-diagnostics")
    messages = [json.loads(line) for line in report.splitlines()]
    executable, linked = contract_artifacts(messages, "libtorrent")
    peer, peer_build = contract_artifacts(messages, "libtorrent_peer")
    require(executable != peer and linked == peer_build, "expected two contracts and one bridge")
    if linked != build:
        audit_compilation(linked, sanitizer)
    run(*audit, "--managed", str(executable))
    run(*audit, "--managed-peer", str(peer))
    os.environ["ITO_LT_SEED"] = str((build / "probe/probe_seed").resolve(strict=True))
    os.environ["ITO_LT_ADDRESS"] = str((build / "probe/probe_address").resolve(strict=True))
    for suite in (options, driver, contracts):
        run("cargo", "test", *suite)
        ignored = capture("cargo", "test", *suite, "--", "--ignored", "--list")
        require(not any(line.endswith(": test") for line in ignored.splitlines()),
                "ignored native Rust test")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--release", action="store_true")
    parser.add_argument("--sanitizer", choices=["address", "undefined"], default="")
    args = parser.parse_args()
    try:
        check(args.release, args.sanitizer)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        sys.exit(f"FAIL: {error}")
