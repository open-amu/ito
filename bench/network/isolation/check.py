"""Inject one fault only after the host has acknowledged active transfer."""

from contextlib import ExitStack, contextmanager, nullcontext
import os
from pathlib import Path
import re
import signal
import tempfile

from bench.baseline.volumes import image
from bench.network.child import peer
from bench.network.playback.layout import LENGTH, MIB, source
from .pressure import LIMIT, PreparedImage, pin, pressure


HEALTHY = ("healthy_bytes", "accepted_ns", "stopped_ns", "receipts")
CASES = {
    "disk": ("disk_receipts", "disk_error", "unknown_committed", "disk_failure_ns"),
    "disconnect": ("disconnected_bytes", "disconnect_ns", "victim_accepted_ns",
                   "victim_stopped_ns"),
    "import": ("offered", "imported", "rejected", "queued_bytes", "workers", "import_ns"),
}
FIELDS = frozenset(HEALTHY + ("cut_bytes", "filler_bytes")).union(*CASES.values())


def counters(line, prefix, names):
    tag, *fields = line.split(" ")
    if (tag != prefix or len(fields) != len(names)
            or any(not re.fullmatch(r"0|[1-9][0-9]{0,18}", item) for item in fields)):
        raise ValueError("invalid isolation observation")
    return dict(zip(names, map(int, fields)))


def check(data, mode, smoke):
    expected = set(HEALTHY).union(CASES[mode])
    if mode in ("disk", "disconnect"):
        expected.add("filler_bytes" if mode == "disk" else "cut_bytes")
    if (data.keys() != expected
            or any(type(value) is not int or value < 0 for value in data.values())):
        raise ValueError("invalid fault counters")
    if (not MIB <= data["healthy_bytes"] < LENGTH
            or not 0 < data["accepted_ns"] <= data["stopped_ns"]
            or data["receipts"] != 3 + data.get("imported", 0)):
        raise ValueError("healthy writer failed")
    if mode == "disk":
        # Full, OutcomeUnknown and Unavailable are distinct failed outcomes.
        # Only OutcomeUnknown may later have a committed receipt.
        if (not 0 < data["filler_bytes"] <= LIMIT
                or not 1 <= data["disk_receipts"] <= 64 or not data["disk_failure_ns"]
                or data["disk_error"] not in (1, 2, 3)
                or data["unknown_committed"] > int(data["disk_error"] == 2)):
            raise ValueError("invalid failed receipt")
    elif mode == "disconnect":
        if (not MIB <= data["cut_bytes"] <= data["disconnected_bytes"] < LENGTH
                or not data["disconnect_ns"]
                or not 0 < data["victim_accepted_ns"] <= data["victim_stopped_ns"]):
            raise ValueError("missing interruption")
    elif mode == "import":
        expected = (64, 56, 8, 4) if smoke else (1024, 960, 64, 8)
        if ((data["offered"], data["imported"], data["rejected"], data["workers"]) != expected
                or not 0 < data["queued_bytes"] <= 7680 << 10 or not data["import_ns"]):
            raise ValueError("missing admission pressure")
    else:
        raise ValueError("unknown fault")


def seed(stack, root):
    worker = stack.enter_context(peer(root, os.environ["ITO_LT_SEED"],
                                     "source", str(MIB), "uncapped"))
    return worker, *source(worker.read(), "v1")


def interrupt(worker):
    if worker.child.poll() is not None:
        raise ValueError("seed exited before injection")
    worker.child.kill()
    if worker.child.wait(timeout=10) != -signal.SIGKILL:
        raise ValueError("missing seed termination")


@contextmanager
def prepared_image(parent):
    """Mount and attest before the round. Release the pin before detaching."""
    with image(parent, "full") as mount, pin(mount) as prepared:
        yield prepared


def execute(binary: Path, mode: str, *, smoke: bool = False, image_parent=None, prepared=None):
    """Keep image mounts outside the participant directory subject to recursive cleanup."""
    if mode not in CASES or type(smoke) is not bool:
        raise ValueError("invalid isolation scenario")
    if prepared is not None and (mode != "disk" or image_parent is not None
                                 or type(prepared) is not PreparedImage):
        raise ValueError("invalid prepared image")
    volume = (prepared_image(image_parent or Path.cwd())
              if mode == "disk" and prepared is None else nullcontext(prepared))
    result = {}
    # Detach only after the host exits. A failed detach must leave its image
    # in place, never recurse through a live mount during cleanup.
    with volume as target, ExitStack() as stack:
        if target is not None:
            target.claim()
        parent = Path(stack.enter_context(tempfile.TemporaryDirectory(dir=Path.cwd())))
        healthy, port, topic = seed(stack, parent / "source")
        args = [binary, mode, "smoke" if smoke else "full", port, topic]
        if mode == "disconnect":
            victim, other, expected = seed(stack, parent / "victim")
            if other == port or topic != expected:
                raise ValueError("inconsistent seed pair")
            args.append(other)
        if target is not None:
            args.append(target.path())
        client = stack.enter_context(peer(parent / "client", *args))
        if mode == "disk":
            if client.read() != "fill":
                raise ValueError("missing acknowledged command")
            with pressure(target) as count:
                result["filler_bytes"] = count
                client.send()
                if client.read() != "free":
                    raise ValueError("missing storage barrier")
            client.send()
        elif mode == "disconnect":
            result.update(counters(client.read(), "cut", ["cut_bytes"]))
            if not MIB <= result["cut_bytes"] < LENGTH:
                raise ValueError("late disconnect")
            interrupt(victim)
            client.send()
        result.update(counters(client.read(), mode, CASES[mode]))
        result.update(counters(client.read(), "healthy", HEALTHY))
        if client.read() != "closed" or healthy.child.poll() is not None:
            raise ValueError("incomplete isolation run")
        client.finish(lambda child, _: child.wait(timeout=10), "candidate")
        check(result, mode, smoke)
    return result
