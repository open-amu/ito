"""Parse macOS preflight observations without retaining identifying output."""

import re
from decimal import Decimal


def power(battery, settings):
    modes = re.findall(r"^\s*(lowpowermode|powermode)\s+(\d+)\s*$", settings, re.M)
    return (battery.startswith("Now drawing from 'AC Power'") and bool(modes)
            and all(int(value) != 1 if key == "powermode" else int(value) == 0
                    for key, value in modes))


def assertions(output, pid):
    prefix = f"pid {pid}(caffeinate):"
    active = {field for line in output.splitlines() if line.lstrip().startswith(prefix)
              for field in line.split()}
    return {"PreventSystemSleep", "PreventUserIdleSystemSleep", "PreventDiskIdle"} <= active


def thermal(output):
    lines = {line.strip() for line in output.splitlines() if line.strip()}
    return lines in ({"Note: No thermal warning level has been recorded",
                      "Note: No performance warning level has been recorded"},
                     {"Note: No thermal warning level has been recorded",
                      "Note: No performance warning level has been recorded",
                      "Note: No CPU power status has been recorded"})


def updates(output):
    keys = ("AutomaticDownload", "AutomaticallyInstallMacOSUpdates",
            "ConfigDataInstall", "CriticalUpdateInstall")
    values = {}
    for key in keys:
        matches = re.findall(r"^\s*" + key + r"\s*=\s*([01]);\s*$", output, re.M)
        values[key] = int(matches[0]) if len(matches) == 1 else None
    return values


def backup(status, exclusion, snapshots):
    headers = snapshots.strip().splitlines()
    return (re.findall(r"^\s*Running\s*=\s*(\d+);\s*$", status, re.M) == ["0"]
            and exclusion.split() == ["[Excluded]", "/Volumes/ItoBench"]
            and len(headers) == 1 and headers[0].startswith("Snapshots for ")
            and headers[0].endswith(":"))


def background(output, session_pid):
    """Only publish aggregate CPU and count outside the session tree."""
    processes = {}
    for line in output.splitlines():
        pid, parent, percent = line.split()
        if not re.fullmatch(r"\d+(?:\.\d+)?", percent) or int(pid) in processes:
            raise ValueError("invalid process counters")
        processes[int(pid)] = (int(parent), Decimal(percent))
    if session_pid not in processes:
        raise ValueError("session process missing")
    descendants = {session_pid}
    while True:
        children = {pid for pid, (parent, _) in processes.items() if parent in descendants}
        if children <= descendants:
            break
        descendants |= children
    return {"external_cpu": float(sum(cpu for pid, (_, cpu) in processes.items()
                                      if pid not in descendants)),
            "external_processes": len(processes) - len(descendants)}


def available(output):
    lines = output.splitlines()
    if len(lines) != 2 or "Available" not in lines[0]:
        raise ValueError("missing capacity")
    fields = lines[-1].split()
    if fields[-1] != "/Volumes/ItoBench" or not fields[3].isdigit():
        raise ValueError("unexpected mount")
    return int(fields[3]) * 1024
