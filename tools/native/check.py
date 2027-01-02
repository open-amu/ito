"""Run one offline native build in its own target directory and audit its consumers."""

import argparse
import json
import os
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import asio_build
from compilation import audit as audit_compilation
from descriptor_tests import suite_environment
from missing_driver import driver_free_host
from provenance import archive, bridge_bundle
from sources import ROOT, require
from verify import verify


def artifacts(messages: list[dict], *, sanitizer: str = "") -> tuple[Path, Path]:
    """Use this Cargo invocation's output, never a stale directory from a glob."""
    probes = [item for item in messages if item["reason"] == "compiler-artifact"
              and item["target"]["kind"] == ["example"] and item["target"]["name"] == "abi"]
    require(len(probes) == 1 and probes[0]["features"] == ["native"],
            "missing probe or unexpected Cargo features")
    probe = probes[0]
    build = archive(messages, probe["package_id"], sanitizer=sanitizer)
    return Path(probe["executable"]).resolve(strict=True), build


def contract_artifacts(messages: list[dict], name: str, *, kind: str = "test",
                       sanitizer: str = "") -> tuple[Path, Path]:
    """The separate contracts workspace may have its own build script output."""
    require(kind in ("test", "bench"), "unexpected contract target kind")
    products = [item for item in messages if item["reason"] == "compiler-artifact"]
    tests = [item for item in products if item["target"]["kind"] == [kind]
             and item["target"]["name"] == name]
    bridges = [item for item in products if item["target"]["kind"] == ["lib"]
               and item["target"]["name"] == "ito_lt_sys"]
    require(len(tests) == 1 and len(bridges) == 1 and bridges[0]["features"] == ["native"],
            "missing managed contract or mismatched native feature set")
    build = archive(messages, bridges[0]["package_id"], sanitizer=sanitizer)
    return Path(tests[0]["executable"]).resolve(strict=True), build


def capture(*args: str, env=None) -> str:
    return subprocess.check_output(args, text=True, env=env)


def run(*args: str, env=None) -> None:
    subprocess.run(args, check=True, env=env)


def executable_name(name: str) -> str:
    return name + (".exe" if sys.platform == "win32" else "")


def check_contracts(build: Path) -> None:
    """A successful empty or partially registered native suite is not evidence."""
    listing = json.loads(capture("ctest", "--test-dir", str(build), "--show-only=json-v1"))
    expected = {f"managed_{part}_contract": f"tests/native/ito_lt_{part}"
                for part in ("disk", "torrent", "transport")}
    if sys.platform == "win32":
        expected["windows_ipv6_protection"] = "tests/native/ito_lt_ipv6_protection"
    elif sys.platform in ("linux", "darwin"):
        expected["seed_disk_contract"] = "probe/seeding/probe_seed_disk"
    for name, target in expected.items():
        tests = [test for test in listing["tests"] if test["name"] == name]
        require(len(tests) == 1 and tests[0].get("command") and
                Path(tests[0]["command"][0]).resolve() == build / executable_name(target)
                and not any(prop["name"] == "DISABLED" and prop["value"]
                            for prop in tests[0].get("properties", [])),
                f"missing or disabled {name}")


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
    windows = sys.platform == "win32"
    output = ROOT / "target/native" / ("msvc" if windows else host) / profile / (sanitizer or "plain")
    os.environ.update(
        CARGO_NET_OFFLINE="true", CARGO_TARGET_DIR=str(output), ITO_LT_SANITIZER=sanitizer,
        ASAN_OPTIONS="detect_leaks=1:halt_on_error=1",
        UBSAN_OPTIONS="halt_on_error=1:print_stacktrace=1",
    )
    if windows:
        from windows_build import configure
        configure(host, sanitizer)
    elif sanitizer == "address":
        target = host.upper().replace("-", "_")
        os.environ[f"CARGO_TARGET_{target}_LINKER"] = str(ROOT / "tools/native/link-address.sh")
    os.environ.setdefault("CARGO_BUILD_JOBS", "2" if sanitizer else "4")
    return host


def rust_suites(common, mounted_data):
    """The normal pass runs doctests. Replay only compiled targets on a noexec mount."""
    selection = ["--lib", "--tests"] if mounted_data else []
    packages = [[*common, "-p", package, *selection]
                for package in ("ito-lt-sys", "ito-libtorrent", "ito-profile")]
    contracts = [*common, "--manifest-path", "tests/Cargo.toml",
                 "--test", "libtorrent", "--test", "libtorrent_peer"]
    return (*packages, contracts)


def native_arguments(host: str, release: bool) -> list[str]:
    common = ["--locked", "--offline", "--target", host, "--no-default-features",
              "--features", "native"]
    if release:
        common.append("--release")
    return common


def prepare_replay() -> None:
    """Build outside the small noexec volumes. Each mount still runs the full audited pass."""
    host = prepare(False, "")
    common = native_arguments(host, False)
    for suite in rust_suites(common, True):
        run("cargo", "test", *suite, "--no-run")


def run_suite(suite: list[str]) -> None:
    env = suite_environment(suite)
    run("cargo", "test", *suite, *harness_arguments(suite), env=env)
    ignored = capture("cargo", "test", *suite, "--", "--ignored", "--list", env=env)
    require(not any(line.endswith(": test") for line in ignored.splitlines()),
            "ignored native Rust test")


def run_rust_suites(common, mounted_data):
    suites = rust_suites(common, mounted_data)
    overlap = mounted_data or os.environ["ITO_LT_SANITIZER"] == "address"
    if sys.platform != "linux" or not overlap:
        for suite in suites:
            run_suite(suite)
        return

    # Separate binaries own separate native tables and temporary profiles.
    # Both Linux replay and the ASan run can overlap the two long suites.
    # The latter still runs doctests. Join both before returning a mount
    # or removing the driver-free fixture, including on error.
    bridge, driver, profile, contracts = suites
    run_suite(bridge)
    run_suite(driver)
    with ThreadPoolExecutor(max_workers=2) as pool:
        pending = [pool.submit(run_suite, suite) for suite in (profile, contracts)]
        for future in pending:
            future.result()


def run_profile_examples(profile):
    """Cargo test builds examples without exercising their main functions."""
    report = capture("cargo", "metadata", "--locked", "--offline", "--no-deps", "--format-version", "1")
    package, = (p for p in json.loads(report)["packages"] if p["name"] == "ito-profile")
    for target in package["targets"]:
        if target["kind"] == ["example"]:
            run("cargo", "run", *profile, "--example", target["name"])


def harness_arguments(suite: list[str]) -> list[str]:
    """Isolate Windows loopback cases but keep each case's own concurrent sessions."""
    if sys.platform == "win32" and "libtorrent_peer" in suite:
        return ["--", "--test-threads=1"]
    return []


def bundle_args(messages: list[dict]) -> list[str]:
    return ["--bridge-bundle", str(bridge_bundle(messages))] if sys.platform == "win32" else []


def check(release: bool, sanitizer: str, *, mounted_data=False, windows_suite=None) -> None:
    host = prepare(release, sanitizer)
    common = native_arguments(host, release)
    options, driver, profile, contracts = rust_suites(common, False)
    # Keep compilation of the actual probe independent of clippy's artifact tree.
    if not release and not sanitizer:
        os.environ["RUSTDOCFLAGS"] = "-D warnings"
        for package in (options, driver, profile):
            run("cargo", "clippy", *package, "--all-targets", "--", "-D", "warnings")
            run("cargo", "doc", *package, "--no-deps")
        run("cargo", "clippy", *contracts, "--", "-D", "warnings")
    report = capture("cargo", "build", *options, "--example", "abi",
                     "--message-format=json-render-diagnostics")
    messages = [json.loads(line) for line in report.splitlines()]
    probe, build = artifacts(messages, sanitizer=sanitizer)
    audit_compilation(build, sanitizer, messages)
    run("cmake", "--build", str(build), "--target", "ito_lt_checks",
        "--parallel", os.environ["CARGO_BUILD_JOBS"])
    asio_build.check_dependencies(build, probes=True)
    audit = [sys.executable, "-B", "tools/native/linkage.py"]
    if sanitizer:
        audit.extend(["--sanitizer", sanitizer])
    run(*audit, *bundle_args(messages), str(probe))
    run(*audit, str(build / "tests/native" / executable_name("ito_lt_archive")))
    for executable in ("probe_seed", "probe_client", "probe_address"):
        run(*audit, "--peer", str(build / "probe" / executable_name(executable)))
    run(str(probe))
    # Each Windows worker needs its own audited probes. Only the workspace
    # runs CTest, whose fixtures reserve paired TCP and UDP ports serially.
    if windows_suite != "contracts":
        check_contracts(build)
        run("ctest", "--test-dir", str(build), "--output-on-failure", "--no-tests=error",
            "--parallel", "1" if sys.platform == "win32" else "3")
    if windows_suite == "workspace":
        for suite in (options, driver, profile):
            run_suite(suite)
        run_profile_examples(profile)
        return
    with driver_free_host(host, release):
        report = capture("cargo", "test", *contracts, "--no-run",
                         "--message-format=json-render-diagnostics")
        messages = [json.loads(line) for line in report.splitlines()]
        executable, linked = contract_artifacts(messages, "libtorrent", sanitizer=sanitizer)
        peer, peer_build = contract_artifacts(messages, "libtorrent_peer", sanitizer=sanitizer)
        require(executable != peer and linked == peer_build, "expected two contracts and one bridge")
        # Cargo may bundle a different rlib even when both workspaces point
        # at the same CMake output. Check both consumers independently.
        audit_compilation(linked, sanitizer, messages)
        run(*audit, "--managed", *bundle_args(messages), str(executable))
        run(*audit, "--managed-peer", *bundle_args(messages), str(peer))
        for name in ("SEED", "ADDRESS"):
            path = build / "probe" / executable_name("probe_" + name.lower())
            os.environ["ITO_LT_" + name] = str(path.resolve(strict=True))
        if windows_suite == "contracts":
            run_suite(contracts)
            return
        run_rust_suites(common, mounted_data)
        run_profile_examples(profile)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--release", action="store_true")
    parser.add_argument("--windows-suite", choices=("workspace", "contracts"), action="append",
                        help="run one independently built Windows release suite")
    parser.add_argument("--sanitizer", choices=["address", "undefined"], default="")
    parser.add_argument("--mounted-data", action="store_true",
                        help="replay compiled suites with a noexec data directory")
    parser.add_argument("--prepare-replay", action="store_true",
                        help="precompile debug test targets before mounting a test filesystem")
    args = parser.parse_args()
    if args.windows_suite and (len(args.windows_suite) != 1 or sys.platform != "win32"
                               or not args.release or args.sanitizer not in ("", "address")
                               or args.mounted_data or args.prepare_replay):
        parser.error("select one Windows suite only for a release build with or without AddressSanitizer")
    if args.prepare_replay and (args.mounted_data or args.release or args.sanitizer):
        parser.error("replay preparation is a separate debug build")
    try:
        if args.prepare_replay:
            prepare_replay()
        else:
            check(args.release, args.sanitizer, mounted_data=args.mounted_data,
                  windows_suite=args.windows_suite[0] if args.windows_suite else None)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        sys.exit(f"FAIL: {error}")
