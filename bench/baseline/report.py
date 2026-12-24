"""Write private, replayable numeric evidence without raw streams or exception text."""

from datetime import datetime, timezone
from pathlib import Path
import json
import math
import os
import re
import tarfile

from bench.baseline.manifest import digest
from bench.baseline import redaction

FILES = ("manifest.json", "checks.jsonl", "samples.jsonl", "summary.json")
OUTCOMES = {"valid", "environment", "integrity", "sampling", "process", "invalid_rounds",
            "round_limit", "pass", "fail", "undecided", "regression", "improvement",
            "stable", "observed", "diagnostic", "complete", "budget", "source_limited",
            "cancelled", "running", "extend", "unavailable"}
BUILD_KEYS = {"commit", "clean", "profile", "features", "tools", "cmake", "programs",
              "source_lock", "overlays", "native_licenses", "packages"}
DEVICE_KEYS = {"model", "chip", "ram", "volume", "system", "build", "updates", "purge_authorized"}
SAFE = re.compile("[a-z][a-z0-9_-]{0,63}")


def numeric(data, fields):
    """The scenario supplies field names in code, never from a measured process."""
    if type(data) is dict:
        if not data.keys() <= fields:
            raise ValueError("unexpected sample field")
        for value in data.values():
            numeric(value, fields)
    elif type(data) in (tuple, list):
        for value in data:
            numeric(value, fields)
    elif type(data) in (float, int, bool):
        if not math.isfinite(data) or data < 0:
            raise ValueError("invalid metric")
    elif type(data) is not str or data not in OUTCOMES:
        raise ValueError("unexpected sample value")


def validate(manifest):
    expected = {"format", "device", "development", "builds", "commands", "writes"}
    if (manifest.keys() != expected or manifest["format"] != 1
            or type(manifest["development"]) is not bool
            or manifest["device"].keys() != DEVICE_KEYS
            or not manifest["builds"] or not manifest["commands"]
            or manifest["writes"].keys() != {"planned_bytes", "actual_bytes", "series_bytes"}):
        raise ValueError("incomplete manifest")
    redaction.device(manifest["device"])
    if any(type(v) is not int or v < 0 for v in manifest["writes"].values()):
        raise ValueError("invalid write totals")
    for build in manifest["builds"]:
        if (build.keys() != BUILD_KEYS or build["clean"] is not True or not all(build.values())
                or not re.fullmatch("[a-f0-9]{40}", build["commit"])):
            raise ValueError("invalid build record")
        redaction.inventory(build)
    for command in manifest["commands"]:
        if (command[:2] != ["./tools/check.sh", "baseline"] or len(command) < 3
                or not all(re.fullmatch(r"[-a-zA-Z0-9_.]+", arg) and ".." not in arg
                           for arg in command[2:])):
            raise ValueError("invalid reproduction command")


def private_destination(parent, platform, series, commit):
    if (platform not in ("macos", "linux-vm") or not SAFE.fullmatch(series)
            or not re.fullmatch("[a-f0-9]{40}", commit)):
        raise ValueError("invalid session identity")
    stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%S%fZ")
    destination = parent / platform / series / f"{stamp}-{commit[:12]}"
    destination.mkdir(mode=0o700, parents=True)
    return destination


class Report:
    """One writer per newly created directory. Each appended row survives the next failure."""

    def __init__(self, directory):
        self.root = directory
        for name in FILES[1:3]:
            (directory / name).touch(mode=0o600, exist_ok=False)

    def write(self, name, data, fields=frozenset()):
        if name not in FILES:
            raise ValueError("unknown record")
        if name == "manifest.json":
            validate(data)
        else:
            numeric(data, fields)
        line = json.dumps(data, allow_nan=False, sort_keys=True, separators=(",", ":")) + "\n"
        path = self.root / name
        append = name.endswith(".jsonl")
        output = path if append else path.with_suffix(".new")
        with output.open("a" if append else "x", encoding="ascii") as stream:
            stream.write(line)
            stream.flush()
            os.fsync(stream.fileno())
        if not append:
            output.replace(path)

    def archive(self, outside):
        """No caller paths, uid, group, or unrelated directory contents in the tar."""
        if not outside.is_absolute() or outside.resolve().is_relative_to(Path.cwd().resolve()):
            raise ValueError("external archive directory required")
        path = outside / (self.root.name + ".tar.gz")
        with path.open("xb") as stream:
            os.fchmod(stream.fileno(), 0o600)
            with tarfile.open(fileobj=stream, mode="w:gz", format=tarfile.USTAR_FORMAT) as archive:
                for name in FILES:
                    with (self.root / name).open("rb") as item:
                        header = tarfile.TarInfo(name)
                        header.size = os.fstat(item.fileno()).st_size
                        header.mode = 0o600
                        archive.addfile(header, item)
        return path.name, digest(path)
