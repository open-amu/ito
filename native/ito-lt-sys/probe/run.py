"""Run one isolated loopback swarm and export only structured observations.

The seed lives until stdin EOF. A checkpoint message from a still-live client
is the sole trigger for forced termination. Its replacement starts only after wait().
"""

import argparse
import json
import os
import re
import subprocess
import sys
import tempfile
import time
from contextlib import ExitStack, contextmanager
from pathlib import Path

from checkpoint import FAULTS, pin
from supervisor import KILLED, exclusive, ready

# On Windows a venv executable launches another process. The scripted
# stand-ins must run in the exact process the supervisor will terminate.
PYTHON = sys._base_executable if os.name == "nt" else sys.executable

EVENTS = {
    "checked", "confirmed", "discarded", "dropped", "duplicate_rejected", "file_denied", "finished",
    "inventory_required", "metadata", "paused", "priority", "read_verified", "removed",
    "renamed", "saved", "select", "rechecked",
}
COUNTERS = {
    "selected_bytes", "preallocated", "claimed_pieces", "restored_pieces", "parts", "torrent_logs",
    "peer_logs", "blocks", "dropped", "lost_priority", "transfer_us", "writes", "reads",
    "v1_hashes", "v2_hashes", "peak_jobs", "boundary_bytes", "stops", "closed", "detached",
}
RECOVERY = {"managed_restart", *FAULTS}
MAX_MESSAGE = 64 * 1024
CLIENT_SECONDS = 60
# Let the seed's own 30-second readiness check report its failure first.
SEED_READY_SECONDS = 35
SEED_EXIT_SECONDS = 15


class ProtocolError(Exception):
    """Only messages assembled from known labels and status codes may be printed."""


def require(condition, message: str) -> None:
    if not condition:
        raise ProtocolError(message)


@contextmanager
def launch(executable: Path, work: Path, *args, hold: bool = False):
    # Inherit stderr so sanitizer reports bypass both the JSON parser and the
    # protocol buffer. A pipe lets the seed and crash client wait for the host.
    # Windows has no shebang dispatch for the test peers.
    command = [PYTHON, "-B", executable] if os.name == "nt" and executable.suffix == ".py" else [executable]
    with subprocess.Popen([*command, *args], cwd=work, stdout=subprocess.PIPE,
                          stdin=subprocess.PIPE if hold else subprocess.DEVNULL) as child:
        try:
            yield child
        finally:
            if child.poll() is None:
                child.kill()
                child.wait()


def receive(child: subprocess.Popen, deadline: float) -> bytes:
    # A readiness event alone does not bound readline() on a partial record.
    require(ready(child.stdout, deadline), "pipe timed out")
    return os.read(child.stdout.fileno(), 4096)


def wait(child: subprocess.Popen, deadline: float, expected: int = 0) -> None:
    status = child.wait(timeout=max(0, deadline - time.monotonic()))
    require(status == expected, f"unexpected process exit {status}")


def message(child: subprocess.Popen, deadline: float) -> bytes:
    reply = bytearray()
    while True:
        data = receive(child, deadline)
        if not data:
            wait(child, deadline)
            raise ProtocolError("missing or incomplete response")
        reply.extend(data)
        if os.name == "nt" and reply.endswith(b"\r\n"):
            del reply[-2]
        require(len(reply) <= MAX_MESSAGE, "oversized response")
        if b"\n" in data:
            require(reply.find(b"\n") == len(reply) - 1, "unexpected extra response")
            return bytes(reply[:-1])


def finish(child: subprocess.Popen, deadline: float, expected: int = 0) -> None:
    require(not receive(child, deadline), "unexpected extra output")
    wait(child, deadline, expected)


def fields(pairs: list) -> dict:
    result = {}
    for key, value in pairs:
        require(key not in result, "invalid field")
        if key == "events":
            require(isinstance(value, list) and all(
                isinstance(event, str) and event in EVENTS for event in value
            ), "invalid event list")
        elif key != "mode":
            require(key in COUNTERS and type(value) is int and value >= 0, "invalid counter")
        result[key] = value
    return result


def record(reply: bytes, mode: str, kind: str) -> None:
    result = json.loads(reply.decode("utf-8"), object_pairs_hook=fields)
    require(isinstance(result, dict) and result.get("mode") == mode and result.get("events"),
            "incorrect client mode")
    if mode in RECOVERY:
        # The fixture claims the first, one interior and the final selected
        # piece. Each injected fault touches only the first of those three.
        events = result["events"]
        require(result.get("claimed_pieces") == 3
                and result.get("restored_pieces") == (2 if mode in FAULTS else 3)
                and result.get("selected_bytes", 0) > 0
                and result.get("closed") == result.get("detached") == 1
                and "rechecked" in events and "read_verified" in events
                and events.index("rechecked") < events.index("read_verified"),
                "invalid recovery evidence")
    print(json.dumps(dict(result, kind=kind), separators=(",", ":")), flush=True)


def run_client(executable: Path, work: Path, mode: str, torrent: Path, port: str, kind: str) -> None:
    output = work / "output"
    # A previous trial may not prepopulate or redirect another pair's root.
    work.mkdir()
    output.mkdir()
    with ExitStack() as held:
        if mode == "restart" or mode in RECOVERY:
            before = "managed_crash" if mode in RECOVERY else "crash"
            deadline = time.monotonic() + CLIENT_SECONDS
            with launch(executable, work, before, torrent, output, port, hold=True) as writer:
                if mode in RECOVERY:
                    # The live writer checks the supervisor's proof against its
                    # original descriptors before it may transfer or close them.
                    require(message(writer, deadline) == b"pin", "missing pin barrier")
                    snapshot = held.enter_context(pin(work))
                    writer.stdin.write(b"pinned\n")
                    writer.stdin.flush()
                require(message(writer, deadline) == b"checkpoint", "missing checkpoint barrier")
                require(writer.poll() is None, "writer exited before checkpoint kill")
                writer.kill()
                finish(writer, deadline, KILLED)
            if mode in RECOVERY and os.name == "nt":
                require(exclusive(snapshot.directory, after_kill=True), "writer lock still held")
            if mode in FAULTS:
                snapshot.damage(mode)
        deadline = time.monotonic() + CLIENT_SECONDS
        with launch(executable, work, mode, torrent, output, port) as child:
            reply = message(child, deadline)
            finish(child, deadline)
            record(reply, mode, kind)


def run(seed: Path, client: Path, kind: str) -> None:
    step = "seed"
    try:
        with tempfile.TemporaryDirectory(prefix="ito-lt-") as tmp:
            root = Path(tmp).resolve()
            source = root / "seed"
            data = source / "data"
            data.mkdir(parents=True)
            with launch(seed.resolve(), source, data, kind, hold=True) as host:
                reply = message(host, time.monotonic() + SEED_READY_SECONDS)
                require(re.fullmatch(rb"[0-9]{1,5}", reply) and 0 < int(reply) <= 65535,
                        "invalid seed port")
                torrent = data / "seed.torrent"
                require(torrent.is_file() and torrent.stat().st_size, "missing seed metadata")
                trials = ["managed", "denied", "default", "dropped", "restart",
                          "managed_restart", "managed_corrupt"]
                if kind == "v1":
                    trials.append("managed_boundary")
                for step in trials:
                    require(host.poll() is None, "seed exited early")
                    run_client(client.resolve(), root / step, step, torrent, reply.decode("ascii"), kind)
                step = "seed shutdown"
                require(host.poll() is None, "seed exited early")
                host.stdin.close()
                finish(host, time.monotonic() + SEED_EXIT_SECONDS)
    except subprocess.TimeoutExpired:
        sys.exit(f"FAIL: {kind} {step}: process timed out")
    except (OSError, ValueError, RuntimeError):
        sys.exit(f"FAIL: {kind} {step}: process, filesystem or JSON error")
    except ProtocolError as error:
        sys.exit(f"FAIL: {kind} {step}: {error}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("seed", type=Path)
    parser.add_argument("client", type=Path)
    parser.add_argument("kind", choices=("v1", "v2", "hybrid"))
    args = parser.parse_args()
    run(args.seed, args.client, args.kind)
