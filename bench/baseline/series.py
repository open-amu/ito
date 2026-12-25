"""Serialize measurements across platforms and charge incomplete sessions to their series."""

from contextlib import contextmanager
import fcntl
import json
import math
import os
import signal
import subprocess
import threading
import time

from bench.baseline import budget, rusage

# Revision one lacked a marker and tested only the bare driver's headroom.
B01_METHOD = 2


@contextmanager
def exclusive(root):
    root.mkdir(parents=True, exist_ok=True, mode=0o700)
    descriptor = os.open(root, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        fcntl.flock(descriptor, fcntl.LOCK_EX | fcntl.LOCK_NB)
        yield
    finally:
        os.close(descriptor)


def previous(parent, device, tools, *, formal_b01=False):
    total = 0
    calibration = None
    peak = 0
    for path in sorted(parent.glob("*/manifest.json")):
        manifest = json.loads(path.read_text())
        for item in manifest["builds"]:
            if item["tools"] != tools:
                raise ValueError("new toolchain requires new series")
        for key in ("model", "system", "build", "chip", "ram"):
            if manifest["device"][key] != device[key]:
                raise ValueError("new reference requires new series")
        total += manifest["writes"]["actual_bytes"]
        summary = json.loads(path.with_name("summary.json").read_text())
        if formal_b01 and summary.get("b01_method") != B01_METHOD:
            raise ValueError("B01 limits and scoring changed, start a new series")
        if "calibration" in summary["groups"] or any(
                command[2:3] == ["calibrate"] for command in manifest.get("commands", [])):
            calibration = None
        if summary["result"] != "complete":
            continue
        for key, value in summary["groups"].items():
            if key == "calibration" and "short" in value:
                calibration = value
            if key.startswith(("download-", "calibration")):
                peak = max(peak, value.get("peak", 0))
    # A series change resets calibration. The prior rate remains an input
    # solely to the write forecast, never to a performance comparison.
    completed = sorted(parent.parent.glob("*/*/summary.json"), key=lambda p: p.parent.name)
    previous_series = None
    for path in reversed(completed):
        if path.parent.parent == parent:
            continue
        if previous_series is not None and path.parent.parent != previous_series:
            continue
        summary = json.loads(path.read_text())
        if summary.get("result") != "complete":
            continue
        previous_series = path.parent.parent
        for key, group in summary["groups"].items():
            if key.startswith(("download-", "calibration")):
                peak = max(peak, group.get("peak", 0))
    return total, calibration, math.ceil(peak)


def reserve_week(root, full, development):
    """A cancelled full run still consumes the development-machine slot."""
    if not full or not development:
        return
    marker = root / ".development-session"
    last = int(marker.read_text()) if marker.exists() else None
    now = int(time.time())
    budget.check_frequency(now, last, development=True, full=True)
    marker.write_text(str(now))


@contextmanager
def awake():
    with subprocess.Popen(["caffeinate", "-ims", "-w", str(os.getpid())],
                          stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL) as child:
        try:
            yield child.pid
        finally:
            child.terminate()
            child.wait(timeout=10)


@contextmanager
def watch_writes(limit, read=rusage.device_written):
    """A single session-owned sampler interrupts even a blocked long trial."""
    stop = threading.Event()
    fault = threading.Event()

    def poll():
        while not stop.wait(3):
            try:
                current = read()
                if current >= limit.initial + budget.SESSION_MAX or current < limit.initial:
                    raise budget.Exhausted("write limit")
            except (OSError, ValueError, KeyError, budget.Exhausted, subprocess.SubprocessError):
                fault.set()
                if not stop.is_set():
                    os.kill(os.getpid(), signal.SIGINT)
                return

    sampler = threading.Thread(target=poll, name="device-writes")
    sampler.start()
    try:
        yield
    except KeyboardInterrupt:
        if fault.is_set():
            raise budget.Exhausted("device write guard") from None
        raise
    finally:
        stop.set()
        sampler.join()
