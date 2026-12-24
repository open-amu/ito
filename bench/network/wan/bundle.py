"""The guest reads a fixed set of verified tools, tuples and offline fixtures."""

import json
from pathlib import Path
import re
import stat

from .scenario import GIB, MIB, require
from ..throughput.fixtures import digest

PROGRAMS = ("probe_throughput", "network_throughput", "libtorrent_peer",
            "probe_playback", "network_playback")
MODULES = {
    "tools/native": ("sources", "wan_isolation", "wan_calibration", "wan_evidence"),
    "bench/network": ("child",),
    "bench/network/playback": ("evidence", "layout"),
    "bench/network/throughput": ("channel", "fixtures", "timeline", "window"),
    "bench/network/wan": ("bundle", "guest", "linux", "playback", "scenario", "setup", "validation"),
}
SCRIPTS = {f"{directory}/{item}.py" for directory, modules in MODULES.items() for item in modules}
FIXTURES = [(width * MIB, length * GIB) for width in (1, 4) for length in (8, 64)]
NAMES = {"build.json"} | set(PROGRAMS) | SCRIPTS | {
    f"fixtures/position-v1-{width}-{length}/{name}"
    for width, length in FIXTURES for name in ("digests", "sample.torrent")
}
DIRECTORIES = {"tests"} | {str(p) for name in NAMES for p in Path(name).parents if p != Path(".")}


def inventory(root):
    require(not root.is_symlink() and root.is_dir())
    files = set()
    directories = set()
    for path in root.rglob("*"):
        require(not path.is_symlink())
        name = str(path.relative_to(root))
        mode = path.stat().st_mode
        if stat.S_ISDIR(mode):
            directories.add(name)
            require(stat.S_IMODE(mode) == 0o755)
        else:
            files.add(name)
            require(stat.S_ISREG(mode))
            require(stat.S_IMODE(mode) == (0o755 if name in PROGRAMS else 0o644))
    require(directories == DIRECTORIES and files == NAMES | {"manifest.json"})
    return {name: digest(root / name) for name in sorted(NAMES)}


def verify(root, revision):
    require(re.fullmatch("[a-f0-9]{40}", revision))
    observed = inventory(root)
    data = root / "manifest.json"
    require(0 < data.stat().st_size <= 8192)
    require(data.read_bytes() == manifest(revision, observed))
    return observed


def manifest(revision, files):
    return json.dumps(dict(revision=revision, files=files), sort_keys=True).encode("ascii")
