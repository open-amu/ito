"""Build an offline WAN image. Never pull, start the base, or mount the checkout.

Run as `python3 -B -m bench.network.wan.image` at the pinned revision.
On Linux, stage DIR requires the same offline sources as the E4 native checks.
On the Mac, pack DIR sha256:ID requires that same checkout and a preloaded,
compatible Linux base with /opt, /usr/bin/python3, setpriv, tc and the runtime
libraries. Only the clean stage/ito inventory crosses the Docker socket.
"""

import argparse
import json
from pathlib import Path
import subprocess

from . import build, bundle, docker
from .scenario import require


def pack(directory, base, revision=None):
    docker.digest(base)
    revision = build.clean_revision() if revision is None else revision
    root = directory / "ito"
    bundle.verify(root, revision)
    client = docker.engine()
    report = subprocess.check_output(
        [*client, "image", "inspect", "--format", "{{json .}}", base],
        stderr=subprocess.DEVNULL, timeout=15,
    )
    info = json.loads(report)
    require(info["Os"] == "linux" and info["Architecture"] == "arm64")
    require(info["Id"] == base and not info["Config"].get("Volumes"))
    with docker.container(client, base, ["--user=0:0"], ["--version"]) as token:
        subprocess.run([*client, "cp", str(root.resolve(strict=True)), token + ":/opt/"],
                       timeout=120, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        image = subprocess.check_output(
            [*client, "commit", "--change", "LABEL ito.wan.revision=" + revision, token],
            timeout=120, text=True, stderr=subprocess.DEVNULL,
        )
    return docker.digest(image.strip())


def main():
    parser = argparse.ArgumentParser(allow_abbrev=False, description=__doc__)
    sub = parser.add_subparsers(required=True, dest="action")
    sub.add_parser("stage").add_argument("directory", type=Path)
    install = sub.add_parser("pack")
    install.add_argument("directory", type=Path)
    install.add_argument("base")
    install.add_argument("--revision", help="require this exact guest revision instead of local HEAD")
    args = parser.parse_args()
    if args.action == "stage":
        build.stage(args.directory)
    else:
        print(pack(args.directory, args.base, args.revision))


if __name__ == "__main__":
    main()
