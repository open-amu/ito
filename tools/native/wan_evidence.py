"""Keep only bounded, typed observations. Never archive Rust or tracker output."""

from contextlib import contextmanager
from datetime import datetime, timezone
import json
import os
from pathlib import Path
import platform
import re
import subprocess
import tempfile
import time
from typing import Optional

from sources import ROOT, require


PHASES = frozenset({"download", "upload", "recheck", "first_piece", "revoke"})
INTERRUPTIONS = frozenset({"http_cancel", "udp_retry"})
PLAIN_PHASES = PHASES | INTERRUPTIONS | {"task_limit"}
TIMINGS = INTERRUPTIONS | {"revoke"}
MAX_SAMPLES = 256
MAX_OUTPUT = 256 * 1024
MAX_RESUME_SESSIONS = 16
MAX_WIRE_EVENTS = 512
# Single-threaded libtest may print progress on the same line as a sample.
PROGRESS = rb"(?:\.*|test [a-zA-Z0-9_:]+ \.\.\. )"
LINE = re.compile(PROGRESS + rb"ITO_WAN phase=([a-z_]{1,16}) "
                  rb"bytes=([0-9]{1,20}) elapsed_us=([0-9]{1,20})")
WIRE = re.compile(PROGRESS + rb"ITO_WIRE(?: (.*))?")
EVENT = re.compile(rb"(request|reply|cancel)=(0|[1-9][0-9]{0,9})")
INBOUND = frozenset({"tcp", "utp", "discovery"})
CONTRACTS = frozenset({"dht_download", "shared_dht", "managed_dht", "v2_discovery",
                       "dht_ipv6", "dht_nat", "dht_announcement", "independent_pex", "tracker_ipv6",
                       "outbound_ipv6", "listener_replacement", "managed_listener", "managed_ports",
                       "slow_handshake", "socks5", "network_switch", "private_listener", "utp_out",
                       "mapping_stop", "mapping_renew", "mapping_close",
                       "mapping_pause", "mapping_flush", "listener_backoff",
                       "managed_profile", "managed_announce", "managed_reconnect", "managed_upload",
                       "task_limits", "local_edits", "managed_capacity"})
LINK = re.compile(PROGRESS + rb"ITO_LINK ([a-z0-9_]{1,24})=passed")


# Panic messages can contain credentials. Keep only known source locations.
LOCATION = re.compile(rb"panicked at (?:[a-zA-Z0-9_./-]+/)?"
                      rb"(wan|crash|switch|gateway|profile|managed|upload|reconnect|peer|discovery|shared|v2|tracker|inbound|"
                      rb"listening|slots|mapping|replacement|sockets|ipv6_only|announcement|outbound|limits|local_edits|capacity|"
                      rb"pending|tracker_ipv6|tls|proxy|pex|wire|resume|transfer|interruption|unconfirmed)"
                      rb"\.rs:([1-9][0-9]{0,4}):[0-9]{1,4}:$")


def locations(data: bytes) -> str:
    found = {}
    for line in data[:MAX_OUTPUT].splitlines():
        match = LOCATION.search(line)
        if match:
            found[f"{match[1].decode('ascii')}.rs:{int(match[2])}"] = None
            if len(found) == 4:
                break
    return " at " + ", ".join(found) if found else ""


def links(data: bytes, plain: bool) -> dict[str, str]:
    confirmed = {}
    for line in data.splitlines():
        if b"ITO_LINK" not in line:
            continue
        match = LINK.fullmatch(line)
        require(plain and match is not None, "unexpected link evidence")
        name = match[1].decode("ascii")
        require(name in INBOUND | CONTRACTS and name not in confirmed, "invalid or duplicate link evidence")
        confirmed[name] = "passed"
    missing = (INBOUND | CONTRACTS) - confirmed.keys() if plain else set()
    require(not missing, "missing link evidence: " + ", ".join(sorted(missing)))
    return confirmed


def resume_trace(line: bytes) -> list[dict]:
    """Accept the full wire index range so a failing request remains observable."""
    match = WIRE.fullmatch(line)
    require(match is not None, "invalid wire trace syntax")
    events = [] if match[1] is None else match[1].split(b" ", MAX_WIRE_EVENTS)
    require(len(events) <= MAX_WIRE_EVENTS, "excessive wire trace")
    trace = []
    for event in events:
        field = EVENT.fullmatch(event)
        require(field is not None and int(field[2]) < 2**32, "invalid wire event")
        trace.append({"event": field[1].decode("ascii"), "piece": int(field[2])})
    return trace


def samples(data: bytes, rows: list[dict], traces: Optional[list[list[dict]]] = None) -> None:
    require(len(data) <= MAX_OUTPUT, "excessive WAN contract output")
    for line in data.splitlines():
        if b"ITO_WIRE" in line:
            require(traces is not None and len(traces) < MAX_RESUME_SESSIONS, "unexpected wire trace")
            traces.append(resume_trace(line))
            continue
        if b"ITO_WAN" not in line:
            continue
        match = LINE.fullmatch(line)
        require(match is not None, "invalid WAN measurement syntax")
        phase = match[1].decode("ascii")
        count, elapsed = int(match[2]), int(match[3])
        require(phase in PLAIN_PHASES and len(rows) < MAX_SAMPLES, "unexpected WAN measurement")
        require(count < 2**64 and 0 < elapsed < 2**64 and ((count == 0) == (phase in TIMINGS)),
                "invalid WAN byte or time measurement")
        if phase == "udp_retry":
            require(elapsed >= 15_000_000, "early UDP retransmission")
        if phase == "task_limit":
            # Twelve 16 KiB pieces at 24 KiB/s. Allow the two edge ticks
            # of the scheduler and enforce the existing transfer deadline.
            require(count == 196608 and 7_000_000 <= elapsed < 15_000_000,
                    "invalid task limit measurement")
            require(not any(row["phase"] == phase for row in rows), "duplicate task limit measurement")
        item = {"phase": phase, "bytes": count, "elapsed_us": elapsed}
        if phase in ("download", "upload", "task_limit"):
            # Diagnostic only. Neither rehashing nor time to first piece
            # contributes to the measured transfer rate.
            item["mib_per_s"] = round(count * 1_000_000 / elapsed / (1024 * 1024), 6)
        rows.append(item)


def collect(command: list[str], env: dict, evidence: dict) -> None:
    """Only successful tests with every phase can attest a transfer."""
    rows = evidence["samples"] = []
    traces = None
    if evidence.get("mode") == "plain":
        traces = evidence["resume_traces"] = []
    try:
        result = subprocess.run(command, cwd=ROOT / "tests", env=env, timeout=180,
                                umask=0o077, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    except subprocess.TimeoutExpired as error:
        evidence["stage"] = "timeout"
        data = error.output or b""
        samples(data[:data.rfind(b"\n") + 1], rows, traces)
        raise ValueError("isolated WAN contract exceeded 180 seconds") from None
    evidence["exit_code"] = result.returncode
    samples(result.stdout, rows, traces)
    require(result.returncode == 0, "isolated WAN contract failed" + locations(result.stdout))
    evidence["stage"] = "measurements"
    observed = {row["phase"] for row in rows}
    expected = PLAIN_PHASES if evidence.get("mode") == "plain" else PHASES
    missing = expected - observed
    require(not missing, "missing WAN phases: " + ", ".join(sorted(missing)))
    require(observed == expected, "unexpected WAN phases for the current link")
    confirmed = links(result.stdout, evidence.get("mode") == "plain")
    # Five phases attest one transfer across a process restart. Each
    # interruption and each independently confirmed link attests one test.
    # The task_limit sample belongs to the task_limits link.
    verified = 1 + len(INTERRUPTIONS & observed) + len(confirmed)
    require(evidence.get("listed_tests") == verified, "unverified WAN test count")
    evidence["verified_tests"] = verified
    evidence["inbound"] = {name: state for name, state in confirmed.items() if name in INBOUND}
    evidence["contracts"] = {name: state for name, state in confirmed.items() if name in CONTRACTS}
    evidence["drop_first_udp_connect"] = "udp_retry" in observed
    for row in rows:
        print("WAN", json.dumps(row, sort_keys=True), flush=True)


def folder(release: bool) -> Path:
    profile = ROOT / "target/ci/wan" / ("release" if release else "debug")
    profile.mkdir(mode=0o700, parents=True, exist_ok=True)
    # Never let a previous run supply a missing phase or a missing mode.
    return Path(tempfile.mkdtemp(dir=profile, prefix="run-"))


def environment(release: bool, unshaped: bool) -> dict:
    image = os.environ.get("ImageVersion", "")
    machine = platform.machine()
    kernel = re.match(r"[0-9]+\.[0-9]+\.[0-9]+", platform.release())
    command = "./tools/check.sh network wan" + (" --release" if release else "")
    return {
        "command": command + (" --unshaped" if unshaped else ""),
        "profile": "release" if release else "debug",
        "topology": "docker-none" if unshaped else "linux-netns-loopback",
        "expected_modes": ["plain"] if unshaped else ["plain", "netem", "ipv6", "gateway"],
        "runner_image": image if re.fullmatch(r"[0-9]{8}\.[0-9]{1,5}\.[0-9]{1,5}", image) else None,
        "machine": machine if machine in ("aarch64", "x86_64") else None,
        "linux": kernel[0] if kernel else None,
    }


@contextmanager
def record(path: Path, **fields):
    """Publish a new file even on failure, without exception text or raw logs."""
    start = time.monotonic_ns()
    entry = {"schema": 1, "utc": datetime.now(timezone.utc).isoformat(),
             "status": "failed", **fields}
    try:
        yield entry
        entry.update(status="passed", stage="complete")
    finally:
        entry["duration_us"] = (time.monotonic_ns() - start) // 1000
        with tempfile.NamedTemporaryFile(dir=path.parent, mode="w", delete=False) as output:
            json.dump(entry, output, allow_nan=False, sort_keys=True, indent=2)
            output.write("\n")
        os.replace(output.name, path)
