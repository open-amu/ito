"""Run a controlled loopback experiment with the exact bridge linked by Cargo."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
from typing import Optional

from check import bundle_args, capture, contract_artifacts, executable_name, prepare, run
from compilation import audit
from sources import BRIDGE, ROOT, require


# Keep the process fixture and its native target paired. No user-supplied
# addresses, build directories or executable paths cross the check entry.
PEERS = {
    "capacity": Path("probe/probe_seed"),
    "playback": Path("probe/throughput/probe_throughput"),
    "throughput": Path("probe/throughput/probe_throughput"),
}


def build_benchmark(name: str, peer: Path) -> Path:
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
    messages = [json.loads(line) for line in report.splitlines()]
    binary, build = contract_artifacts(messages, target, kind="bench")
    run("cmake", "--build", str(build), "--target", peer.name, "--parallel",
        os.environ["CARGO_BUILD_JOBS"])
    audit(build, "", messages)
    fixture = (build / peer.with_name(executable_name(peer.name))).resolve(strict=True)
    linkage = [sys.executable, "-B", "tools/native/linkage.py"]
    run(*linkage, "--peer", str(fixture))
    role = "--profile-benchmark" if name == "capacity" and sys.platform == "darwin" else "--benchmark"
    run(*linkage, role, *bundle_args(messages), str(binary))
    if name == "throughput":
        run(str(binary), "verify-reuse")
    os.environ.update(ITO_LT_BUILD=str(build), ITO_LT_BENCH=str(binary),
                      ITO_LT_SEED=str(fixture))
    return directory


def measure(name: str, source_quota: Optional[str] = None, *, rounds: Optional[int] = None,
            pressure: Optional[str] = None, reuse_slots: bool = False,
            seeding: Optional[str] = None) -> None:
    directory = build_benchmark(name, PEERS[name])
    if seeding:
        run(sys.executable, "-B", str(directory / "seeding.py"), seeding)
        return
    if pressure:
        storage = ["--reuse-slots"] if reuse_slots else []
        run(sys.executable, "-B", "-m", "bench.network.throughput.pressure", pressure, *storage)
        return
    quota = ["--source-quota", source_quota] if source_quota else []
    samples = ["--rounds", str(rounds)] if rounds else []
    run(sys.executable, "-B", str(directory / "check.py"), *quota, *samples)


def seed_session(mode: str) -> None:
    from contention import build_probe

    if mode == "paired":
        slots = (ROOT / "limits/bt_session_slots.inc").read_text(encoding="ascii").strip()
        require(slots == "8", "paired seed-session requires exactly eight download slots")
    run(sys.executable, "-B", "-m", "unittest", "discover", "-s", "bench/network/seed_session")
    probe = build_probe(Path("seeding/probe_seed_session"))
    run(sys.executable, "-B", "-m", "bench.network.seed_session.trial", str(probe), mode)


def check() -> None:
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    probes = parser.add_subparsers(dest="experiment", required=True)
    discovery = probes.add_parser("discovery", allow_abbrev=False)
    discovery.add_argument("--sanitizer", choices=("address", "undefined"))
    mixed = probes.add_parser("mixed", allow_abbrev=False,
                              help="Measure simultaneous download and upload with a short write window")
    mixed.add_argument("workload", choices=("duplex", "playback"))
    mixed.add_argument("service", choices=("owner", "pump", "wait"))
    session = probes.add_parser("seed-session", allow_abbrev=False,
                                help="One read-only session with 100 distinct loopback torrents")
    session.add_argument("mode", choices=("isolation", "paired"))
    disk = probes.add_parser("contention", allow_abbrev=False)
    experiment = disk.add_mutually_exclusive_group()
    experiment.add_argument("--upload-hits", action="store_true",
                            help="Measure repeated reads of verified upload blocks in memory")
    experiment.add_argument("--verification", action="store_true",
                            help="Measure piece verification against in-memory host replies")
    isolated = probes.add_parser("wan", allow_abbrev=False)
    isolated.add_argument("--release", action="store_true")
    isolated.add_argument("--unshaped", action="store_true",
                          help="Only in a disposable Docker --network none --cap-add NET_ADMIN")
    for name in PEERS:
        probe = probes.add_parser(name, allow_abbrev=False)
        if name == "capacity":
            probe.add_argument("--profile", choices=("idle", "download", "playback", "shares", "connections",
                                                     "pieces", "pieces-control"),
                               help="Managed lifecycle on macOS or isolated Linux download, playback and network budgets")
        if name == "playback":
            trial = probe.add_mutually_exclusive_group()
            trial.add_argument("--rounds", type=int, choices=range(1, 101), metavar="1..100")
            trial.add_argument("--cancels", action="store_true",
                               help="Measure repeated requests and discarded payload during playback")
            trial.add_argument("--hot-v1", choices=("preflight", "prepare", "run"),
                               help="Bounded eight-piece macOS comparison with fixed pair counts")
            probe.add_argument("--prior-mib", type=int, metavar="MiB",
                               help="Charge earlier writes against the same hot v1 session limit")
        if name == "throughput":
            trial = probe.add_mutually_exclusive_group()
            trial.add_argument("--checkpoints", action="store_true",
                               help="Windows download with periodic checkpoints and playback")
            probe.add_argument("--files", type=int, help="Equal files for --checkpoints (2..256)")
            probe.add_argument("--file-mib", type=int, help="MiB per file (4096 or 1792 MiB total)")
            trial.add_argument("--source-quota", default="uncapped",
                               choices=("uncapped", "upload-only", "bidirectional"),
                               help="Additional rate limits on the synthetic source only")
            trial.add_argument("--seeding", choices=("paired", "bare", "managed", "receivers"),
                               help="Encrypted hot and cold seed diagnostics on macOS")
            trial.add_argument("--pressure", choices=("owner", "pump"),
                               help="One six-second four-source download diagnostic (8 GiB fixture)")
            probe.add_argument("--reuse-slots", action="store_true",
                               help="With --pressure only, overwrite disposable slots after readback")
    args = parser.parse_args()
    if args.experiment == "playback" and args.prior_mib is not None:
        if args.hot_v1 not in ("preflight", "run") or args.prior_mib < 0:
            parser.error("--prior-mib requires hot v1 preflight or run and a nonnegative amount")
    if args.experiment == "throughput" and args.reuse_slots and not args.pressure:
        parser.error("--reuse-slots requires --pressure")
    split = []
    if args.experiment == "throughput" and (args.files is not None or args.file_mib is not None):
        if (not args.checkpoints or not args.files or not args.file_mib
                or not 2 <= args.files <= 256 or args.files * args.file_mib not in (4096, 1792)):
            parser.error("use --checkpoints --files 2..256 --file-mib N for 4096 or 1792 MiB total")
        split = [str(args.files), str(args.file_mib)]
    if args.experiment == "throughput" and args.checkpoints:
        if sys.platform != "win32" or os.environ.get("CI"):
            parser.error("--checkpoints requires a local Windows host")
        build_benchmark("throughput", PEERS["throughput"])
        run(sys.executable, "-B", "-m", "bench.network.throughput.running", *split)
        return
    if sys.platform == "win32":
        # Reject unsupported resource and cache checks before a build or any trial writes.
        if args.experiment in ("capacity", "mixed"):
            parser.error(f"{args.experiment} is unavailable on Windows")
        if args.experiment == "throughput" and (args.pressure or args.seeding):
            parser.error("--pressure and --seeding are unavailable on Windows")
        if args.experiment == "playback" and (args.hot_v1 or args.cancels):
            parser.error("--hot-v1 and --cancels are unavailable on Windows")
    if args.experiment == "seed-session":
        if sys.platform not in ("linux", "darwin"):
            parser.error("seed-session requires macOS or Linux")
        seed_session(args.mode)
    elif args.experiment == "capacity" and args.profile:
        if sys.platform != ("darwin" if args.profile == "idle" else "linux"):
            parser.error("profile idle requires macOS, other profile measurements require isolated Linux")
        directory = build_benchmark("capacity", PEERS["capacity"])
        run(sys.executable, "-B", str(directory / "lifecycle.py"), args.profile)
    elif args.experiment == "wan":
        import wan
        wan.check(args.release, args.unshaped)
    elif args.experiment == "mixed":
        build_benchmark("contention", PEERS["throughput"])
        run(sys.executable, "-B", "-m", "bench.network.contention.mixed", args.workload, args.service)
    elif args.experiment == "playback" and args.cancels:
        build_benchmark("playback", Path("probe/playback/probe_cancels"))
        run(sys.executable, "-B", "-m", "bench.network.playback.cancels")
    elif args.experiment == "playback" and args.hot_v1:
        command = (sys.executable, "-B", "-m", "bench.network.playback.hot")
        prior = [str(args.prior_mib)] if args.prior_mib else []
        if args.hot_v1 == "run":
            run(*command, "admit", *prior)
        if args.hot_v1 != "preflight":
            build_benchmark("playback", Path("probe/playback/probe_playback"))
        run(*command, args.hot_v1, *prior)
    elif args.experiment == "playback":
        measure("playback", rounds=args.rounds)
    elif args.experiment == "throughput" and args.seeding:
        measure("throughput", seeding=args.seeding)
    elif args.experiment == "throughput" and args.pressure:
        measure("throughput", pressure=args.pressure, reuse_slots=args.reuse_slots)
    elif args.experiment == "contention":
        import contention
        contention.check(verification=args.verification, upload_hits=args.upload_hits)
    elif args.experiment == "discovery":
        # The DHT-on probe runs in its own process beside the DHT-off control.
        options = ["--sanitizer", args.sanitizer] if args.sanitizer else []
        run(sys.executable, "-B", str(ROOT / BRIDGE / "probe/discovery/check.py"), *options)
    else:
        measure(args.experiment, getattr(args, "source_quota", None))


if __name__ == "__main__":
    try:
        check()
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        sys.exit(f"FAIL: {error}")
