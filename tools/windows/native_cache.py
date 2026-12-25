"""Prepare a verified ccache launcher for the Windows native CI jobs."""

import argparse
import hashlib
import io
import os
from pathlib import Path
import re
import subprocess
import tempfile
import urllib.request
import zipfile

VERSION = "4.14.4"
PACKAGE = f"ccache-{VERSION}-windows-x86_64"
URL = f"https://github.com/ccache/ccache/releases/download/v{VERSION}/{PACKAGE}.zip"
SHA256 = "e3084bd3660319dd27d561edb95e33a926b11ca1617985ea50ed8a2ec24fe80e"


def prefix(mode: str) -> str:
    """Never restore across compiler, SDK or instrumentation boundaries."""
    toolset = os.environ["VCToolsVersion"]
    sdk = os.environ["WindowsSDKVersion"].rstrip("\\")
    if not all(re.fullmatch(r"[0-9]+(?:\.[0-9]+)+", value) for value in (toolset, sdk)):
        raise ValueError("expected MSVC toolset and Windows SDK versions")
    return f"native-objects-v1-windows-x64-{mode}-msvc-{toolset}-sdk-{sdk}-ccache-{VERSION}-"


def install(archive: bytes, root: Path) -> dict[str, str]:
    if hashlib.sha256(archive).hexdigest() != SHA256:
        raise ValueError("ccache distribution SHA-256 mismatch")
    with zipfile.ZipFile(io.BytesIO(archive)) as package:
        binary = package.read(f"{PACKAGE}/ccache.exe")
    # The object archive must never supply an executable or a ccache configuration.
    folder = Path(tempfile.mkdtemp(prefix="launcher-", dir=root))
    launcher = folder / "ccache.exe"
    launcher.write_bytes(binary)
    config = folder / "ccache.conf"
    config.touch()
    return {
        "CMAKE_C_COMPILER_LAUNCHER": launcher.as_posix(),
        "CMAKE_CXX_COMPILER_LAUNCHER": launcher.as_posix(),
        "CCACHE_CONFIGPATH": str(config),
        "CCACHE_DIR": str(root / "ccache"),
        "CCACHE_COMPILERCHECK": "content",
        "CCACHE_MAXSIZE": "500M",
    }


def report():
    """A fresh build may miss every lookup, but it must reach the launcher."""
    launcher = os.environ["CMAKE_CXX_COMPILER_LAUNCHER"]
    stats = subprocess.check_output([launcher, "--print-stats"], encoding="utf-8")
    counters = dict(line.split() for line in stats.splitlines())
    hits = int(counters["direct_cache_hit"]) + int(counters["preprocessed_cache_hit"])
    misses = int(counters["cache_miss"])
    print(f"MSVC object cache: {hits} hits, {misses} misses")
    if hits + misses == 0:
        raise SystemExit("No cacheable MSVC compilations reached ccache")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=("release", "address", "report"))
    mode = parser.parse_args().mode
    if mode == "report":
        return report()
    key = prefix(mode)
    with urllib.request.urlopen(URL, timeout=60) as response:
        environment = install(response.read(), Path(os.environ["RUNNER_TEMP"]))
    with open(os.environ["GITHUB_ENV"], "a", encoding="utf-8") as output:
        for name, value in environment.items():
            print(f"{name}={value}", file=output)
    with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as output:
        print(f"prefix={key}", file=output)


if __name__ == "__main__":
    main()
