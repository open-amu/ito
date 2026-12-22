"""Trace the native objects through both static archives into Cargo's bridge.

The linker may silently ignore a second archive if the first one satisfies
all imports. Neither a successful link nor a version string proves which
object supplied it. Compare the actual object bytes before dead stripping.
"""

from collections import defaultdict
from pathlib import Path
import shlex

import dht_source
import handshake_source
from peer_source import GENERATED
from sources import BRIDGE, ROOT, require


def bridge_bundle(messages: list[dict]) -> Path:
    """Accept only the Rust archive emitted for the native bridge in this build."""
    bridges = [item for item in messages if item["reason"] == "compiler-artifact"
               and item["target"]["kind"] == ["lib"] and item["target"]["name"] == "ito_lt_sys"]
    require(len(bridges) == 1 and bridges[0]["features"] == ["native"],
            "expected a single native bridge")
    archives = [Path(name) for name in bridges[0]["filenames"] if name.endswith(".rlib")]
    require(len(archives) == 1, "missing or ambiguous native bridge archive")
    return archives[0].resolve(strict=True)


def members(archive: Path):
    """Yield individual ar payloads without merging equal basenames.

    The pinned builds use Darwin extended names or GNU name tables.
    Reject thin archives, short reads and unrecognized metadata.
    """
    size = archive.stat().st_size
    with archive.open("rb") as stream:
        require(stream.read(8) == b"!<arch>\n", "unsupported native archive")
        strings = b""
        while header := stream.read(60):
            require(len(header) == 60 and header[-2:] == b"`\n", "invalid ar header")
            name = header[:16].rstrip()
            length = int(header[48:58])
            require(0 <= length <= size - stream.tell(), "invalid member size")
            data = stream.read(length)
            require(len(data) == length, "truncated member")
            if length % 2:
                require(stream.read(1) == b"\n", "invalid member padding")
            if name == b"//":
                strings = data
                continue
            if name in (b"/", b"/SYM64/"):
                continue
            if name.startswith(b"#1/"):
                count = int(name[3:])
                require(0 < count <= length, "invalid extended name")
                name, data = data[:count].rstrip(b"\0"), data[count:]
            elif name.startswith(b"/"):
                offset = int(name[1:])
                require(0 <= offset < len(strings), "invalid ar name offset")
                name = strings[offset:strings.index(b"/\n", offset)]
            else:
                name = name.removesuffix(b"/")
            if name in (b"__.SYMDEF", b"__.SYMDEF SORTED", b"__.SYMDEF_64", b"__.SYMDEF_64 SORTED"):
                continue
            if archive.suffix == ".rlib" and (
                name in (b"lib.rmeta", b"lib.rmeta-link")
                or (name.startswith(b"ito_lt_sys-") and name.endswith(b".rcgu.o"))
            ):
                continue
            yield name.decode(), data


def check_members(archive: Path, objects: list[Path]) -> None:
    """Match each object exactly once, including both session.cpp.o files."""
    expected = defaultdict(list)
    for path in objects:
        expected[path.name].append(path)
    require(expected, "empty object set")
    for name, data in members(archive):
        paths = expected.get(name)
        require(paths, f"extra or duplicate native objects in {archive.name}: {name}")
        match = next((path for path in paths if data and path.read_bytes() == data), None)
        require(match is not None, f"wrong object in {archive.name}: {name}")
        paths.remove(match)
    require(not any(expected.values()), f"missing native object in {archive.name}")


def audit(build: Path, commands: list[dict], messages: list[dict]) -> None:
    """Match the CMake compilation database to each static library and the rlib."""
    upstream = []
    bridge = []
    sources = set()
    for entry in commands:
        source = Path(entry["file"]).resolve()
        generated = source.parent == build and source.name in (
            GENERATED, handshake_source.GENERATED, handshake_source.PEER_LIST, *dht_source.ORIGINALS)
        if generated or source.is_relative_to(ROOT / BRIDGE / "vendor/libtorrent"):
            objects = upstream
        elif source.is_relative_to(ROOT / BRIDGE / "cpp"):
            objects = bridge
        else:
            continue
        require(source not in sources, f"duplicate native compilation: {source.name}")
        sources.add(source)
        command = shlex.split(entry["command"])
        outputs = [arg for flag, arg in zip(command, command[1:]) if flag == "-o"]
        require(len(outputs) == 1, "expected one native compiler output")
        path = (Path(entry["directory"]) / outputs[0]).resolve(strict=True)
        require(path.is_relative_to(build), "native object outside the selected build")
        objects.append(path)
    check_members(build / "lib/libtorrent-rasterbar.a", upstream)
    check_members(build / "lib/libito_lt.a", bridge)
    check_members(bridge_bundle(messages), bridge + upstream)
    print(f"PASS: traced {len(sources)} native objects into one Rust archive")
