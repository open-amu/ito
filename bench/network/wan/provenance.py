"""Bind guest toolchain, linker and Cargo inventory to one immutable image."""

import io
import json
import re
import subprocess
import tarfile

from bench.baseline import manifest, redaction, report

from . import bundle, docker
from .scenario import require


def product(binary, role):
    from linkage import check_linkage, inspect

    libraries = inspect("readelf", "--wide", "--program-headers", "--dynamic", str(binary))
    symbols = inspect("nm", "-C", str(binary))
    checked = check_linkage("linux", libraries, symbols, **{role: True})
    return dict(sha256=manifest.digest(binary), libraries=sorted(checked), provenance=True)


def validate(build, revision):
    require(isinstance(build, dict) and build.keys() == report.BUILD_KEYS and build["clean"] is True)
    require(all(isinstance(build[key], dict) for key in ("tools", "programs", "cmake",
                                                        "overlays", "native_licenses")))
    require(isinstance(build["packages"], list) and all(isinstance(item, dict) for item in build["packages"]))
    for program in build["programs"].values():
        require(isinstance(program, dict) and isinstance(program.get("libraries"), list))
    require(build["commit"] == revision and re.fullmatch("[a-f0-9]{40}", revision))
    require(build["tools"].keys() == {"rustc", "cargo", "gcc", "cmake", "iproute2"})
    require(all(build.values()) and build["cmake"].get("CMAKE_BUILD_TYPE") == "Release")
    require(build["programs"].keys() == set(bundle.PROGRAMS))
    redaction.inventory(build)
    return build


def inventory(root, revision, cache, programs):
    tools = {name: manifest.run(root, name, option).splitlines()[0] for name, option in (
        ("rustc", "-V"), ("cargo", "-V"), ("gcc", "-dumpfullversion"), ("cmake", "--version"))}
    ip = re.search(r"iproute2-([0-9.]+)", manifest.run(root, "tc", "-V"))
    require(ip)
    tools["iproute2"] = ip[1]
    config = manifest.settings(cache.read_text(), required=manifest.LINUX_CONFIG)
    roles = {"probe_throughput": "peer", "network_throughput": "benchmark",
             "probe_playback": "peer", "network_playback": "benchmark",
             "libtorrent_peer": "managed_peer"}
    entries = {key: product(path, roles[key]) for key, path in programs.items()}
    build = dict(commit=revision, clean=True, profile="release", features=["native"],
                 tools=tools, cmake=config, programs=entries, **manifest.sources(root))
    return validate(build, revision)


def binary_digests(build):
    return [list(bytes.fromhex(build["programs"][name]["sha256"])) for name in bundle.PROGRAMS]


def inspect(image, revision):
    """Read one small report from a stopped container. Never extract a tar tree."""
    client = docker.engine()
    with docker.container(client, image, ["--user=65534:65534"], ["--version"]) as token:
        raw = subprocess.check_output([*client, "cp", token + ":/opt/ito/build.json", "-"],
                                      timeout=15, stderr=subprocess.DEVNULL)
    require(len(raw) < 256 * 1024)
    with tarfile.open(fileobj=io.BytesIO(raw), mode="r:") as archive:
        member, = archive.getmembers()
        require(member.isreg() and member.name == "build.json" and 0 < member.size <= 128 * 1024)
        return validate(json.load(archive.extractfile(member)), revision)
