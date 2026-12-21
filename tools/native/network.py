"""Run a controlled loopback experiment with the exact bridge linked by Cargo."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import sys

from check import capture, contract_artifacts, prepare, run
from compilation import audit
from sources import BRIDGE, ROOT


# Keep the process fixture and its native target paired. No user-supplied
# addresses, build directories or executable paths cross the check entry.
PEERS = {
    "capacity": Path("probe/probe_seed"),
    "throughput": Path("probe/throughput/probe_throughput"),
}


def measure(name: str) -> None:
    peer = PEERS[name]
    directory = ROOT / "bench/network" / name
    run(sys.executable, "-B", "-m", "unittest", "discover", "-s", str(directory))
    host = prepare(release=True, sanitizer="")
    target = "network_" + name
    options = ["--locked", "--offline", "--manifest-path", "tests/Cargo.toml",
               "--target", host, "--no-default-features", "--features", "native",
               "--bench", target]
    run("cargo", "clippy", *options, "--release", "--", "-D", "warnings")
    report = capture("cargo", "bench", *options, "--no-run",
                     "--message-format=json-render-diagnostics")
    binary, build = contract_artifacts(
        [json.loads(line) for line in report.splitlines()], target, kind="bench")
    run("cmake", "--build", str(build), "--target", peer.name, "--parallel",
        os.environ["CARGO_BUILD_JOBS"])
    audit(build, "")
    fixture = (build / peer).resolve(strict=True)
    linkage = [sys.executable, "-B", "tools/native/linkage.py"]
    run(*linkage, "--peer", str(fixture))
    run(*linkage, "--benchmark", str(binary))
    os.environ.update(ITO_LT_BUILD=str(build), ITO_LT_BENCH=str(binary),
                      ITO_LT_SEED=str(fixture))
    run(sys.executable, "-B", str(directory / "check.py"))


def check() -> None:
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    probes = parser.add_subparsers(dest="experiment", required=True)
    discovery = probes.add_parser("discovery", allow_abbrev=False)
    discovery.add_argument("--sanitizer", choices=("address", "undefined"))
    for name in PEERS:
        probes.add_parser(name)
    args = parser.parse_args()
    if args.experiment == "discovery":
        # DHT changes the upstream ABI. Never route this through a managed build.
        options = ["--sanitizer", args.sanitizer] if args.sanitizer else []
        run(sys.executable, "-B", str(ROOT / BRIDGE / "probe/discovery/check.py"), *options)
    else:
        measure(args.experiment)


if __name__ == "__main__":
    try:
        check()
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        sys.exit(f"FAIL: {error}")
