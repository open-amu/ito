"""Validate multicast and explicit gateway leases in the plain, sealed WAN topology."""

import json
import os
from pathlib import Path
import subprocess

from check import archive, capture
from sources import require
from wan_isolation import LAN_ADDRESSES as ADDRESSES, verify_target


def executable(flags: list[str], build: Path) -> Path:
    """Only the driver test binary linked against the already audited bridge qualifies."""
    output = capture("cargo", "test", *flags, "--no-run", "--lib", "-p", "ito-libtorrent")
    messages = [json.loads(line) for line in output.splitlines()]
    libs = [item for item in messages if item["reason"] == "compiler-artifact"
            and item["target"]["kind"] == ["lib"]]
    tests = [item for item in libs if item["target"]["name"] == "ito_libtorrent"
             and item["profile"]["test"] and item["executable"]]
    sys = [item for item in libs if item["target"]["name"] == "ito_lt_sys"]
    require(len(tests) == len(sys) == 1 and tests[0]["features"] == ["native"]
            and sys[0]["features"] == ["native"], "missing or ambiguous LAN test driver")
    require(archive(messages, sys[0]["package_id"]) == build, "unexpected LAN bridge")
    return Path(tests[0]["executable"]).resolve(strict=True)


def exercise(binary: Path) -> dict:
    """Do not publish evidence if the environment gate skipped either real exchange."""
    for address in ADDRESSES:
        verify_target(address)
    env = dict(os.environ, ITO_ISOLATED_LAN="1")
    env.pop("ITO_WAN_NETEM", None)
    result = subprocess.run([str(binary), "isolated_lan_", "--test-threads=1", "--nocapture"],
                            env=env, timeout=30, umask=0o077, stdin=subprocess.DEVNULL,
                            stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    require(result.returncode == 0 and result.stdout.count(b"ITO_LAN membership=passed") == 1
            and result.stdout.count(b"ITO_LAN mapping=passed") == 1,
            "missing isolated multicast or gateway confirmation")
    for address in ADDRESSES:
        verify_target(address)
    print("PASS: isolated local discovery, listener verification and gateway cleanup", flush=True)
    return {"local_discovery": "passed", "listener_mapping": "passed"}
