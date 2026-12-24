"""Only a prepared, dedicated volume can accept measurement traffic."""

import os
from pathlib import Path
import plistlib
import re
import subprocess
import sys

from bench.baseline import environment as parse, rounds

VOLUME = Path("/Volumes/ItoBench")
GATES = {"power", "thermal", "awake", "updates", "indexing", "backup", "background", "space"}


class NotReady(ValueError):
    """Only fixed gate names can be displayed outside the measurement process."""


def failures(state):
    if state.get("probe_failed"):
        return {"probe_failed"}
    failed = {name for name in GATES if state.get(name) is False}
    if not state.get("valid") and not failed:
        return {"probe_failed"}
    return failed


def admit(pid, guard, planned):
    """Only a busy machine can wait before building. Check all gates on every poll."""
    def ready(_phase):
        failed = failures(inspect(pid, guard, planned))
        if not failed:
            return True
        if failed != {"background"}:
            raise NotReady(", ".join(sorted(failed)))
        return False

    if not ready("preflight"):
        print("Waiting for background CPU before building", flush=True)
        rounds.recover(ready)


def capture(*args):
    return subprocess.check_output(args, stderr=subprocess.DEVNULL, timeout=15,
                                   env={**os.environ, "LC_ALL": "C"}).decode().strip()


def volume(info, containers):
    if not (info["Internal"] and info["SolidState"] and info["GlobalPermissionsEnabled"]
            and info["Writable"] and info["FilesystemName"] == "APFS"
            and info["FilesystemType"] == "apfs" and info["MountPoint"] == str(VOLUME)
            and info["VolumeName"] == VOLUME.name and not info["FileVault"]):
        raise ValueError("dedicated apfs volume required")
    records = [record for container in containers["Containers"]
               if container["ContainerReference"] == info["APFSContainerReference"]
               for record in container["Volumes"]
               if record["DeviceIdentifier"] == info["DeviceIdentifier"]]
    if len(records) != 1 or records[0]["CapacityReserve"] != 0:
        raise ValueError("unexpected volume reservation")
    quota = records[0]["CapacityQuota"]
    # diskutil's documented 200g command uses decimal GB.
    if quota not in (200 * 10**9, 200 * 2**30):
        raise ValueError("unexpected volume quota")
    return {"filesystem": "apfs", "case_sensitive": False, "quota_bytes": quota}


def machine(read=capture, *, diagnostic=False):
    if sys.platform != "darwin" or os.getuid() == 0:
        raise ValueError("unprivileged macos host required")
    model = read("sysctl", "-n", "hw.model")
    chip = read("sysctl", "-n", "machdep.cpu.brand_string")
    ram = int(read("sysctl", "-n", "hw.memsize"))
    if not (re.fullmatch(r"[A-Za-z]+\d+,\d+", model)
            and re.fullmatch(r"Apple M\d+(?: (?:Pro|Max|Ultra))?", chip) and ram >= 16 << 30):
        raise ValueError("unsupported machine")
    if not os.path.ismount(VOLUME) or VOLUME.is_symlink():
        raise ValueError("test volume missing")
    info = plistlib.loads(read("diskutil", "info", "-plist", str(VOLUME)).encode())
    containers = plistlib.loads(read("diskutil", "apfs", "list", "-plist",
                                     info["APFSContainerReference"]).encode())
    try:
        read("sudo", "-n", "-l", "/usr/sbin/purge")
        authorized = True
    except subprocess.CalledProcessError:
        if not diagnostic:
            raise ValueError("cold cache authorization missing") from None
        authorized = False
    return {"model": model, "chip": chip, "ram": ram, "volume": volume(info, containers),
            "system": read("sw_vers", "-productVersion"), "build": read("sw_vers", "-buildVersion"),
            "updates": parse.updates(read("defaults", "read",
                                          "/Library/Preferences/com.apple.SoftwareUpdate")),
            "purge_authorized": authorized}


def inspect(pid, caffeinate_pid, planned, read=capture):
    """Fail closed on command errors and only return approved aggregate fields."""
    root = str(VOLUME)
    try:
        settings = parse.updates(read("defaults", "read", "/Library/Preferences/com.apple.SoftwareUpdate"))
        load = parse.background(read("ps", "-A", "-o", "pid=,ppid=,%cpu="), pid)
        space = parse.available(read("df", "-k", root))
        index = read("mdutil", "-s", root).splitlines()
        checks = {
            "power": parse.power(read("pmset", "-g", "batt"), read("pmset", "-g")),
            "thermal": parse.thermal(read("pmset", "-g", "therm")),
            "awake": parse.assertions(read("pmset", "-g", "assertions"), caffeinate_pid),
            "updates": settings["AutomaticDownload"] == settings["AutomaticallyInstallMacOSUpdates"] == 0,
            "indexing": len(index) == 2 and index[0] in (root + ":", "/System/Volumes/Data" + root + ":") and
                        index[1].strip() in ("Indexing disabled.", "Indexing and searching disabled."),
            "backup": parse.backup(read("tmutil", "status"), read("tmutil", "isexcluded", root),
                                   read("tmutil", "listlocalsnapshots", root)),
            "background": load["external_cpu"] <= 50,
            "space": space * 2 >= planned * 3,
        }
        return {"valid": all(checks.values()), **checks, **load, "available_bytes": space}
    except (OSError, ValueError, subprocess.SubprocessError):
        return {"valid": False, "probe_failed": True}
