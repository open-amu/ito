"""Explicit macOS-only entry for a single local Docker WAN profile."""

import json
import os
from pathlib import Path
import sys

from bench.baseline import report, series

from . import docker, host, provenance, session, summary
from .scenario import MIB, Request, SCENARIOS, require


def add_parser(commands):
    parser = commands.add_parser("wan", description=__doc__, allow_abbrev=False)
    parser.add_argument("--image", required=True, help="immutable Linux image ID, 64 lowercase hex digits")
    parser.add_argument("--revision", required=True, help="commit verified during the offline guest build")
    parser.add_argument("--scenario", choices=SCENARIOS, default="netem")
    parser.add_argument("--piece-mib", type=int, choices=(1, 4), default=1)
    parser.add_argument("--peers", type=int, choices=(1, 4), default=1)
    parser.add_argument("--series", required=True)
    parser.add_argument("--archive", type=Path)
    parser.add_argument("--dedicated", action="store_true", help="use a dedicated reference machine")
    parser.add_argument("--smoke", action="store_true", help="one short diagnostic only")


def command(args):
    tokens = ["./tools/check.sh", "baseline", "wan", "--image", args.image,
              "--revision", args.revision, "--scenario", args.scenario,
              "--piece-mib", str(args.piece_mib), "--peers", str(args.peers), "--series", args.series]
    if args.dedicated:
        tokens.append("--dedicated")
    if args.smoke:
        tokens.append("--smoke")
    return tokens


def execute(args):
    require(sys.platform == "darwin" and os.getuid() != 0 and not os.environ.get("CI"))
    require(report.SAFE.fullmatch(args.series))
    require(args.smoke or args.scenario != "plain")
    if args.archive is not None:
        require(args.archive.is_dir())
        require(not args.archive.resolve().is_relative_to(host.ROOT))
    image = docker.digest("sha256:" + args.image)
    request = Request(args.revision, args.scenario, "managed", args.piece_mib * MIB,
                      args.peers, args.smoke).validate()
    with series.exclusive(host.SERIES):
        record = provenance.inspect(image, request.revision)
        state = host.Session(request, args.series, record, command(args), development=not args.dedicated)
        clients = session.Participants(image, record, state)
        result = session.execute(clients, args.archive.resolve(strict=True) if args.archive else None)
    report.numeric(result, summary.FIELDS)
    print(json.dumps(result, sort_keys=True, allow_nan=False))
    require(result["decision"] in ("diagnostic", "observed"))
