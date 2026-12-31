"""Manually collect one authorized public sample. No network access is built in.

The explicitly approved host maps a numeric version to a redistributable public
sample and publisher digest. Read the v1 budget as one JSON object on stdin.
Enforce both byte rates and total traffic, stop on completion or the first
limit, verify the publisher digest, stop sharing and inspect resource closure.
Return one JSON report on stdout and exit 0 even for a measured failure.
Segments are [elapsed milliseconds, newly accepted payload bytes]. No URLs,
identities or diagnostics cross the report boundary. Use one discovery label
for all tracker protocols tried. "connect_timeout" refers to the first TCP
hop only. With SOCKS5 that hop ends at the proxy. A proxy's CONNECT failure
or reply timeout cannot establish that the tracker itself timed out.
See test_smoke.py.
"""

import argparse
import contextlib
import datetime
import fcntl
import json
import os
from pathlib import Path
import selectors
import signal
import subprocess
import sys
import tempfile
import time

PROJECT = Path(__file__).resolve().parents[2]
ROOT = PROJECT / "target/network-smoke"
MAX_SESSION_CONNECTIONS = int((PROJECT / "limits/bt_session_connections.inc").read_text(encoding="ascii"))
MAX_RATE = int((PROJECT / "limits/bt_session_rate.inc").read_text(encoding="ascii"))
MAX_REPORT = 8192
MAX_SEGMENTS = 360
DISCOVERY = (
    "none", "http_tracker", "https_tracker", "udp_tracker",
    "http_and_https", "http_and_udp", "https_and_udp", "http_https_and_udp",
)
STAGES = {
    "complete": (None,),
    "no_seed": ("discovery", "transfer"),
    "unreachable": ("discovery", "transfer"),
    "connect_timeout": ("discovery",),
    "response_failed": ("discovery",),
    "rate_limited": ("discovery", "transfer"),
    "policy_denied": ("authorization", "discovery", "transfer"),
    "time_limit": ("discovery", "transfer", "verification"),
    "traffic_limit": ("discovery", "transfer"),
    "digest_mismatch": ("verification",),
    "shutdown_failed": ("shutdown",),
}
FIELDS = {
    "discovery", "first_piece_ms", "segments", "peak_connections", "traffic_bytes",
    "exit_reason", "failure_stage", "digest_verified", "sharing_stopped",
    "remaining_connections", "remaining_handles",
}


def require(condition):
    if not condition:
        raise ValueError


def count(value, maximum, minimum=0):
    require(type(value) is int and minimum <= value <= maximum)
    return value


def unique(pairs):
    values = dict(pairs)
    require(len(values) == len(pairs))
    return values


def measure(raw, budget):
    """Reject unknown fields and inconsistent claims before constructing evidence."""
    require(len(raw) <= MAX_REPORT)
    data = json.loads(raw.decode("ascii"), object_pairs_hook=unique)
    require(type(data) is dict and data.keys() == FIELDS)
    reason = data["exit_reason"]
    require(type(reason) is str and reason in STAGES and data["failure_stage"] in STAGES[reason])
    require(data["discovery"] in DISCOVERY)
    peak = count(data["peak_connections"], MAX_SESSION_CONNECTIONS)
    count(data["remaining_connections"], peak)
    count(data["remaining_handles"], 65535)
    require(type(data["sharing_stopped"]) is bool and type(data["digest_verified"]) is bool)
    drained = data["sharing_stopped"] and not (data["remaining_connections"] or data["remaining_handles"])
    require(drained == (reason != "shutdown_failed"))
    segments = data["segments"]
    require(type(segments) is list and len(segments) <= MAX_SEGMENTS)
    deadline = budget["deadline_seconds"] * 1000
    traffic = count(data["traffic_bytes"], budget["traffic_bytes"])
    elapsed = valid = 0
    rates = []
    first = data["first_piece_ms"]
    for segment in segments:
        require(type(segment) is list and len(segment) == 2)
        duration = count(segment[0], deadline - elapsed, 1)
        payload = count(segment[1], traffic - valid)
        if payload and not valid:
            count(first, elapsed + duration, elapsed)
        elapsed += duration
        valid += payload
        rates.append(payload * 1000 // duration)
    require((first is None) == (valid == 0))
    require(not valid or peak > 0)
    require(not peak or data["discovery"] != "none")
    require(reason != "no_seed" or not valid)
    require(not (data["digest_verified"] or reason == "digest_mismatch") or valid > 0)
    if reason != "shutdown_failed":
        require(data["digest_verified"] == (reason == "complete"))
    return dict(data, segment_Bps=rates, valid_bytes=valid)


def read_host(host, budget):
    """Read at most one bounded report. Never inherit the caller's ambient credentials."""
    deadline = time.monotonic() + budget["deadline_seconds"] + 5
    with subprocess.Popen([host], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          stderr=subprocess.DEVNULL, start_new_session=True,
                          env={"PATH": os.defpath, "LC_ALL": "C"}) as process:
        try:
            process.stdin.write(json.dumps(budget).encode() + b"\n")
            process.stdin.close()
            raw = bytearray()
            with selectors.DefaultSelector() as events:
                events.register(process.stdout, selectors.EVENT_READ)
                while True:
                    if not events.select(max(0, deadline - time.monotonic())):
                        raise TimeoutError
                    block = os.read(process.stdout.fileno(), MAX_REPORT + 1 - len(raw))
                    if not block:
                        break
                    raw.extend(block)
                    require(len(raw) <= MAX_REPORT)
            status = process.wait(timeout=max(0, deadline - time.monotonic()))
            if status:
                raise OSError
            return measure(raw, budget)
        finally:
            if process.returncode is None:
                with contextlib.suppress(ProcessLookupError):
                    os.killpg(process.pid, signal.SIGKILL)


def collect(host, budget):
    try:
        return read_host(host, budget)
    except (TimeoutError, subprocess.TimeoutExpired):
        reason = "host_timeout"
    except (ValueError, RecursionError):
        reason = "invalid_report"
    except (OSError, subprocess.SubprocessError):
        reason = "host_failed"
    except KeyboardInterrupt:
        reason = "interrupted"
    # A failed probe says nothing about the state of any physical resources.
    return {"exit_reason": reason, "failure_stage": "host"}


def archive(directory, host, budget, interval):
    """Skip a recent sample unless forced. Serialize even forced runs per build and sample."""
    system, _, _, _, machine = os.uname()
    require(system in ("Linux", "Darwin") and machine in ("x86_64", "arm64", "aarch64"))
    platform = f"{system}-{machine}"
    path = directory / platform / str(budget["build"]) / str(budget["sample_version"])
    path.mkdir(parents=True, mode=0o700, exist_ok=True)
    with contextlib.ExitStack() as cleanup:
        lock = os.open(path, os.O_DIRECTORY | os.O_NOFOLLOW)
        cleanup.callback(os.close, lock)
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        start = datetime.datetime.now(datetime.timezone.utc)
        cutoff = start.timestamp() - interval
        if interval and any(item.stat().st_mtime > cutoff for item in path.glob("*.json")):
            return "not_due"
        with tempfile.NamedTemporaryFile(dir=path, suffix=".tmp", delete=False) as output:
            pending = Path(output.name)
            cleanup.callback(pending.unlink, missing_ok=True)
            result = collect(host, budget)
            record = dict(result, platform=platform, started_utc=start.isoformat(), budget=budget)
            output.write(json.dumps(record, sort_keys=True, allow_nan=False).encode() + b"\n")
            output.flush()
            os.fsync(output.fileno())
        # Publish only complete evidence and never replace a prior run.
        os.link(pending, pending.with_suffix(".json"))
        return result["exit_reason"]


class Arguments(argparse.ArgumentParser):
    def error(self, message):
        # argparse normally reflects arbitrary supplied strings on stderr.
        raise ValueError


def main(argv):
    parser = Arguments(prog="smoke.py", description=__doc__, allow_abbrev=False)
    parser.add_argument("--host", required=True, type=Path, help="Approved absolute executable path")
    parser.add_argument("--approved-public-sample", required=True, type=int, dest="sample_version")
    parser.add_argument("--build", required=True, type=int, help="Anonymous build number")
    parser.add_argument("--directory", type=Path, default=ROOT)
    parser.add_argument("--interval-hours", type=int, default=168, help="Minimum interval, default 168 hours")
    parser.add_argument("--now", action="store_true", help="Retest after a policy or dependency change")
    parser.add_argument("--download-Bps", type=int, default=8 << 20)
    parser.add_argument("--upload-Bps", type=int, default=1 << 20)
    parser.add_argument("--traffic-bytes", type=int, default=8 << 30)
    parser.add_argument("--deadline-seconds", type=int, default=1800)
    try:
        options = [arg.partition("=")[0] for arg in argv if arg.startswith("--")]
        require(len(options) == len(set(options)))
        args = parser.parse_args(argv)
        require(args.host.is_absolute() and args.host.is_file() and os.access(args.host, os.X_OK))
        hours = count(args.interval_hours, 8760, 1)
        budget = dict(version=1, sample_version=count(args.sample_version, 65535, 1),
                      build=count(args.build, 2147483647, 1),
                      download_Bps=count(args.download_Bps, MAX_RATE, 1),
                      upload_Bps=count(args.upload_Bps, MAX_RATE, 1),
                      traffic_bytes=count(args.traffic_bytes, 16 << 30, 1),
                      deadline_seconds=count(args.deadline_seconds, 3600, 1))
        reason = archive(args.directory, args.host, budget, 0 if args.now else hours * 3600)
    except (OSError, ValueError):
        print("invalid configuration or archive unavailable", file=sys.stderr)
        return 2
    print(reason)
    return 0 if reason in ("complete", "not_due") else 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
