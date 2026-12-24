"""Derive evidence from the exact locked checkout and inspected build products."""

from hashlib import sha256
import json
from pathlib import Path
import re
import subprocess

BRIDGE = Path("native/ito-lt-sys")
CONFIG = {"BUILD_SHARED_LIBS", "CMAKE_BUILD_TYPE", "CMAKE_CXX_FLAGS",
          "CMAKE_CXX_FLAGS_RELEASE", "CMAKE_C_FLAGS", "CMAKE_C_FLAGS_RELEASE",
          "CMAKE_OSX_ARCHITECTURES", "CMAKE_OSX_DEPLOYMENT_TARGET", "asserts",
          "deprecated-functions", "developer-options", "dht", "encryption", "exceptions",
          "extensions", "gnutls", "i2p", "invariant-checks", "logging", "streaming"}


def run(root, *args):
    return subprocess.check_output(args, cwd=root, text=True,
                                   stderr=subprocess.DEVNULL).strip()


def digest(path):
    checksum = sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            checksum.update(block)
    return checksum.hexdigest()


LINUX_CONFIG = CONFIG - {"CMAKE_OSX_ARCHITECTURES", "CMAKE_OSX_DEPLOYMENT_TARGET"}


def settings(cache, *, required=CONFIG):
    """Do not copy CMake paths, arbitrary definitions or environment settings."""
    options = {}
    for line in cache.splitlines():
        key, _, entry = line.partition(":")
        if key not in required:
            continue
        kind, _, value = entry.partition("=")
        if kind not in ("BOOL", "STRING") or not re.fullmatch(r"[- \w.+;]*", value, re.ASCII):
            raise ValueError("unexpected cmake option")
        if key in options:
            raise ValueError("ambiguous cmake option")
        options[key] = value
    if options.keys() != required or options["CMAKE_BUILD_TYPE"] != "Release":
        raise ValueError("missing release settings")
    return options


def licenses(metadata):
    packages = []
    for package in metadata["packages"]:
        entry = {name: package[name] for name in ("name", "version", "license")}
        if not all(entry.values()):
            raise ValueError("missing package license")
        packages.append(entry)
    if not packages:
        raise ValueError("empty package graph")
    return sorted(packages, key=lambda item: (item["name"], item["version"]))


def sources(root):
    bridge = root / BRIDGE
    lock = bridge / "sources.lock"
    boost = json.loads(lock.read_text())["boost"]["directory"]
    vendor = bridge / "vendor/libtorrent"
    license_paths = {"libtorrent": vendor / "COPYING", "try_signal": vendor / "deps/try_signal/LICENSE",
                     "boost": root / "target/native-src" / boost / "LICENSE_1_0.txt"}
    metadata = run(root, "cargo", "metadata", "--format-version", "1", "--manifest-path",
                   "tests/Cargo.toml", "--features", "native", "--locked", "--offline")
    patches = {p.name: digest(p) for p in sorted((bridge / "cmake").glob("*.cmake"))}
    patches.update({p.name: digest(p) for p in sorted((root / "tools/native").glob("*_source.py"))
                    if not p.name.startswith("test_")})
    if not patches:
        raise ValueError("missing overlay inputs")
    return {"source_lock": digest(lock), "overlays": patches,
            "native_licenses": {name: digest(path) for name, path in license_paths.items()},
            "packages": licenses(json.loads(metadata))}


def toolchain(root):
    tools = {tool: run(root, tool, option).splitlines()[0] for tool, option in
             (("rustc", "-V"), ("cargo", "-V"), ("clang", "--version"), ("cmake", "--version"))}
    tools["xcode"] = " ".join(run(root, "xcodebuild", "-version").splitlines())
    if any("/" in value or len(value) > 200 for value in tools.values()):
        raise ValueError("unexpected toolchain output")
    return tools


def build(root, commit, cache, products):
    """Accept only verified products produced in a detached, clean checkout."""
    if (not re.fullmatch("[0-9a-f]{40}", commit) or run(root, "git", "rev-parse", "HEAD") != commit
            or run(root, "git", "status", "--porcelain", "--untracked-files=all",
                   "--ignore-submodules=none")):
        raise ValueError("unclean benchmark checkout")
    if not products or any(not item["libraries"] or not item["provenance"]
                           or not re.fullmatch("[a-f0-9]{64}", item["sha256"])
                           for item in products.values()):
        raise ValueError("missing linkage evidence")
    return {"commit": commit, "clean": True, "profile": "release", "features": ["native"],
            "tools": toolchain(root), "cmake": settings(cache.read_text()), "programs": products,
            **sources(root)}
