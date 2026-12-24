"""One local entry point for E5. Offline test discovery never invokes a live check."""

import argparse
from pathlib import Path
import os
import subprocess
import sys

from bench.baseline import budget, coordinator, files, groups, preflight, rounds, series
from bench.network.wan import run as wan

ROOT = Path(__file__).resolve().parents[2]


def parser():
    top = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    commands = top.add_subparsers(required=True, dest="command")
    wan.add_parser(commands)
    commands.add_parser("managed-writeback", allow_abbrev=False,
                        help="time one 192 MiB managed write and readback diagnostic")
    probe = commands.add_parser("writeback", allow_abbrev=False,
                                help="one disposable APFS diagnostic, up to 144 MiB of writes")
    probe.add_argument("layout", choices=("spread", "paired", "dense"))
    interval = probe.add_mutually_exclusive_group()
    for option in ("--push", "--sync"):
        interval.add_argument(option, type=int, choices=(4, 8, 16, 64, 256, 1024), default=0,
                              help="request writeback after this many writes")
    volumes = commands.add_parser("files", allow_abbrev=False)
    volumes.add_argument("--images-only", action="store_true",
                         help="only check registration in disposable local images")
    commands.add_parser("preflight", help="check formal calibration readiness without flushing caches")
    commands.add_parser("groups", help="list individual reproducible workloads")
    for kind in ("calibrate", "session"):
        command = commands.add_parser(kind, allow_abbrev=False)
        command.add_argument("--series", required=True)
        command.add_argument("--commit", default="HEAD", help="candidate full commit hash")
        command.add_argument("--archive", type=Path, help="existing directory outside the checkout")
        command.add_argument("--dedicated", action="store_true", help="use a dedicated reference machine")
        if kind == "session":
            command.add_argument("--group", action="append", choices=groups.GROUPS, required=True,
                                 metavar="NAME", help="repeat to run several groups with one build")
            command.add_argument("--compare", help="baseline full commit hash")
            command.add_argument("--smoke", action="store_true", help="one short diagnostic per group")
            command.add_argument("--allow-purge", action="store_true",
                                 help="allow system cache eviction for cold diagnostic groups")
        else:
            command.set_defaults(smoke=False, compare=None)
    return top


def readiness():
    """Report only failed gate names. Never print local device or account identifiers."""
    device = preflight.machine(diagnostic=True)
    with series.awake() as guard:
        state = preflight.inspect(os.getpid(), guard, groups.CALIBRATION.peak())
    failed = preflight.failures(state)
    if not device["purge_authorized"]:
        failed.add("cold_cache")
    return sorted(failed)


def main():
    top = parser()
    args = top.parse_args()
    if args.command == "groups":
        print("\n".join(groups.GROUPS))
        return
    if os.environ.get("CI") or sys.platform != "darwin" or os.geteuid() == 0:
        top.error("live checks require an unprivileged macOS reference host")
    if args.command == "preflight":
        failed = readiness()
        if failed:
            sys.exit("FAIL: " + ", ".join(failed))
        print("PASS: calibration gates")
        return
    if args.command == "wan":
        return wan.execute(args)
    if args.command == "writeback":
        from bench.baseline import writeback
        return writeback.run(args.layout, args.push or args.sync, bool(args.sync))
    if args.command == "managed-writeback":
        from bench.baseline import writeback
        writeback.workspace()
        subprocess.run(["cargo", "bench", "--offline", "--locked", "--manifest-path",
                        "tests/Cargo.toml", "--bench", "file_io", "--", "writeback"],
                       check=True, cwd=ROOT)
        return
    if args.command == "files":
        files.run(ROOT, images_only=args.images_only)
        return
    result = coordinator.execute(ROOT, args)
    if args.command == "calibrate" and result["result"] != "complete":
        sys.exit("FAIL: long calibration window unavailable")
    if any(row["decision"] in ("fail", "regression", "undecided", "source_limited",
                               "unavailable") for row in result["groups"].values()):
        sys.exit("FAIL: incomplete or adverse comparison")


if __name__ == "__main__":
    try:
        main()
    except (rounds.Invalid, budget.Exhausted, preflight.NotReady) as error:
        sys.exit("FAIL: " + str(error))
    except (OSError, ValueError, subprocess.SubprocessError):
        sys.exit("FAIL: reference checks did not complete")
