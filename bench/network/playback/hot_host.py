"""Scope this series to a private directory on the internal APFS data volume."""

import os
from pathlib import Path
import plistlib
import re
import shutil
import stat
import sys

from bench.baseline import environment, manifest, preflight, rusage
from .hot_writes import LIMIT

VOLUME = Path("/System/Volumes/Data")


def checkout():
    # Notes may be revised independently. All build and probe inputs, including
    # untracked modules and submodules, must coincide with the recorded commit.
    root = Path.cwd()
    if manifest.run(root, "git", "status", "--porcelain", "--untracked-files=all",
                    "--ignore-submodules=none", "--", ".", ":(exclude)docs/",
                    ":(exclude).agent/", ":(exclude)AGENTS.md", ":(exclude)README.md",
                    ":(exclude)Ito-RFC-0001-Review-Kit/"):
        raise ValueError("uncommitted benchmark inputs")
    return manifest.run(root, "git", "rev-parse", "HEAD")


def artifacts():
    from bench.baseline.build import product

    root = Path.cwd()
    cache = Path(os.environ["ITO_LT_BUILD"]) / "CMakeCache.txt"
    programs = {"network_playback": product(Path(os.environ["ITO_LT_BENCH"]), False),
                "probe_playback": product(Path(os.environ["ITO_LT_SEED"]), True)}
    return dict(profile="release", features=["native"],
                tools=manifest.toolchain(root), cmake=manifest.settings(cache.read_text()),
                programs=programs, **manifest.sources(root))


def private(path):
    info = path.lstat()
    if not (path.name.endswith(".noindex") and stat.S_ISDIR(info.st_mode)
            and info.st_uid == os.getuid() and stat.S_IMODE(info.st_mode) == 0o700
            and info.st_dev == VOLUME.stat().st_dev):
        raise ValueError("private playback directory required")
    return info.st_dev, info.st_ino


def machine(read=preflight.capture):
    if sys.platform != "darwin" or os.getuid() == 0:
        raise ValueError("unprivileged macOS required")
    model = read("sysctl", "-n", "hw.model")
    chip = read("sysctl", "-n", "machdep.cpu.brand_string")
    ram = int(read("sysctl", "-n", "hw.memsize"))
    info = plistlib.loads(read("diskutil", "info", "-plist", str(VOLUME)).encode())
    if not (re.fullmatch(r"[A-Za-z]+\d+,\d+", model)
            and re.fullmatch(r"Apple M\d+(?: (?:Pro|Max|Ultra))?", chip) and ram >= 16 << 30
            and info["MountPoint"] == str(VOLUME) and info["FilesystemType"] == "apfs"
            and all(info[key] for key in ("Internal", "SolidState", "Writable", "GlobalPermissionsEnabled"))):
        raise ValueError("internal Apple Silicon data volume required")
    return dict(model=model, chip=chip, ram=ram, filesystem="apfs", dedicated=False,
                system=read("sw_vers", "-productVersion"), build=read("sw_vers", "-buildVersion"))


def admit(inspect):
    """Before building, only external CPU load may postpone admission."""
    def ready(_phase):
        state = inspect()
        if state["valid"]:
            return True
        if preflight.failures(state) != {"background"}:
            raise ValueError("playback admission failed")
        return False

    if not ready("admission"):
        from bench.baseline import rounds
        rounds.recover(ready)


class Host:
    """The SSD counter is corroboration only. Charge independent process
    counters so unrelated writes during sustained recovery cannot consume a pair.
    """

    def __init__(self, path, guard):
        self.path = path
        self.guard = guard
        self._identity = private(path)
        self._initial = rusage.device_written(VOLUME)
        self._last = self._initial

    def device_bytes(self):
        if private(self.path) != self._identity:
            raise ValueError("playback directory changed")
        current = rusage.device_written(VOLUME)
        if current < self._last:
            raise ValueError("device counter reset")
        self._last = current
        return current - self._initial

    def inspect(self, read=preflight.capture):
        # A .noindex workspace has no dedicated volume or global exclusion.
        # Check backup activity and record this distinct series explicitly.
        device = self.device_bytes()
        space = shutil.disk_usage(self.path).free
        settings = environment.updates(read("defaults", "read", "/Library/Preferences/com.apple.SoftwareUpdate"))
        power = environment.power(read("pmset", "-g", "batt"), read("pmset", "-g"))
        thermal = environment.thermal(read("pmset", "-g", "therm"))
        backup = read("tmutil", "status")
        awake = environment.assertions(read("pmset", "-g", "assertions"), self.guard)
        load = environment.background(read("ps", "-A", "-o", "pid=,ppid=,%cpu="), os.getpid())
        checks = dict(power=power, thermal=thermal, awake=awake, space=space * 2 >= LIMIT * 3,
                      updates=settings["AutomaticDownload"] == settings["AutomaticallyInstallMacOSUpdates"] == 0,
                      backup=re.findall(r"^\s*Running\s*=\s*(\d+);\s*$", backup, re.M) == ["0"],
                      background=load["external_cpu"] <= 50)
        return dict(valid=all(checks.values()), **checks, **load, available_bytes=space,
                    device_bytes=device, update_policy=settings)
