"""Only schema-defined inventory values may leave the measurement host."""

import re

from bench.baseline.manifest import CONFIG, LINUX_CONFIG

HASH = r"[a-f0-9]{64}"


def match(pattern, value):
    if type(value) is not str or not re.fullmatch(pattern, value, re.ASCII):
        raise ValueError("unsafe manifest text")


def device(data):
    match(r"[A-Za-z]+\d+,\d+", data["model"])
    match(r"Apple M\d+( (Pro|Max|Ultra))?", data["chip"])
    match(r"\d+(\.\d+){1,2}", data["system"])
    match(r"\d+[A-Za-z]\d+[a-z]?", data["build"])
    volume = data["volume"]
    if (volume.keys() != {"filesystem", "case_sensitive", "quota_bytes"}
            or volume["filesystem"] != "apfs" or volume["case_sensitive"] is not False
            or type(volume["quota_bytes"]) is not int or type(data["ram"]) is not int
            or type(data["purge_authorized"]) is not bool):
        raise ValueError("invalid test device")
    flags = data["updates"]
    if (flags.keys() != {"AutomaticDownload", "AutomaticallyInstallMacOSUpdates",
                         "ConfigDataInstall", "CriticalUpdateInstall"}
            or not all(v in (None, 0, 1) for v in flags.values())):
        raise ValueError("invalid software update settings")


def inventory(build):
    linux = build["tools"].keys() == {"rustc", "cargo", "gcc", "cmake", "iproute2"}
    if linux:
        # Existing B01-only archives remain readable. New guest images also
        # pin both live playback participants as an indivisible pair.
        download = {"probe_throughput", "network_throughput", "libtorrent_peer"}
        playback = {"probe_playback", "network_playback"}
        if build["programs"].keys() not in (download, download | playback):
            raise ValueError("unexpected WAN suite")
    elif build["tools"].keys() != {"rustc", "cargo", "clang", "cmake", "xcode"}:
        raise ValueError("unexpected toolchain")
    if (build["profile"] != "release" or build["features"] != ["native"]
            or build["cmake"].keys() != (LINUX_CONFIG if linux else CONFIG)
            or build["native_licenses"].keys() != {"boost", "libtorrent", "try_signal"}):
        raise ValueError("unexpected build settings")
    for value in build["cmake"].values():
        match(r"[- \w.+;]*", value)
    for value in build["tools"].values():
        match(r"[- \w.+():]{1,200}", value)
    match(HASH, build["source_lock"])
    for key, value in build["overlays"].items():
        match(r"[A-Za-z_]+\.(cmake|py)", key)
        match(HASH, value)
    for value in build["native_licenses"].values():
        match(HASH, value)
    for item in build["packages"]:
        if item.keys() != {"name", "version", "license"}:
            raise ValueError("unexpected cargo metadata")
        match(r"[\w-]+", item["name"])
        match(r"[\w.+-]+", item["version"])
        match(r"[\w \-+()./]+", item["license"])
    for name, program in build["programs"].items():
        if not linux:
            match(r"(network|probe)_[a-z_]+", name)
        if (program.keys() != {"libraries", "provenance", "sha256"} or
                program["provenance"] is not True or not program["libraries"]):
            raise ValueError("unverified program")
        match(HASH, program["sha256"])
        for library in program["libraries"]:
            match(r"[\w.+-]+", library)
