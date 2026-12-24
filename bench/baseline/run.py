"""Entry point for local E5 measurements. Never run live probes in CI."""

import argparse
from pathlib import Path
import os
import subprocess
import sys

from bench.baseline import files

ROOT = Path(__file__).resolve().parents[2]


def main():
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    commands = parser.add_subparsers(required=True, dest="command")
    volumes = commands.add_parser("files", allow_abbrev=False)
    volumes.add_argument("--images-only", action="store_true",
                         help="only check registration in disposable local images")
    args = parser.parse_args()
    if os.environ.get("CI") or sys.platform != "darwin" or os.geteuid() == 0:
        parser.error("live checks require an unprivileged macOS reference host")
    if args.command == "files":
        files.run(ROOT, images_only=args.images_only)


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, subprocess.SubprocessError):
        sys.exit("FAIL: reference checks did not complete")
