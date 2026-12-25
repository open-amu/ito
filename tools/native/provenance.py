"""Trace the native objects through both static archives into Cargo's bridge.

The linker may silently ignore a second archive if the first one satisfies
all imports. Neither a successful link nor a version string proves which
object supplied it. Compare the actual object bytes before dead stripping.
"""

from collections import defaultdict
from pathlib import Path, PureWindowsPath
import shlex
import sys
from typing import Optional

import coff
import dht_source
import handshake_source
import msvc
from peer_source import GENERATED
from sources import BRIDGE, ROOT, require


def archive(messages: list[dict], package_id: str, *, sanitizer: str = "") -> Path:
    scripts = [item for item in messages if item["reason"] == "build-script-executed"]
    builds = [item for item in scripts if item["package_id"] == package_id]
    require(len(builds) == 1, "missing native build script output")
    build = builds[0]
    if sys.platform == "win32":
        from windows_build import check_links
        check_links(build["linked_libs"], sanitizer)
    else:
        require([link for link in build["linked_libs"] if link.startswith("static=")]
                == ["static=ito_lt", "static=torrent-rasterbar"], "unexpected static libraries")
    for script in scripts:
        for link in script["linked_libs"]:
            # Cargo accepts [KIND[:MODIFIERS]=]NAME[:RENAME].
            spec = link.rsplit("=", 1)[-1]
            names = {spec.partition(":")[0]}
            if sys.platform == "win32":
                names = {name.lower().removesuffix(".lib") for name in PureWindowsPath(spec).name.split(":")}
            if names.intersection(("ito_lt", "torrent-rasterbar")):
                require(script is build and link in ("static=ito_lt", "static=torrent-rasterbar"),
                        "unexpected native link owner or linkage")
    paths = build["linked_paths"]
    require(len(paths) == 1 and paths[0].startswith("native="), "unexpected native search paths")
    lib = Path(paths[0].removeprefix("native=")).resolve(strict=True)
    require(lib.name == "lib" and lib.is_relative_to(Path(build["out_dir"]).resolve(strict=True)),
            "native archive outside Cargo output")
    return lib.parent


def bridge_bundle(messages: list[dict]) -> Path:
    """Accept only the Rust archive emitted for the native bridge in this build."""
    bridges = [item for item in messages if item["reason"] == "compiler-artifact"
               and item["target"]["kind"] == ["lib"] and item["target"]["name"] == "ito_lt_sys"]
    require(len(bridges) == 1 and bridges[0]["features"] == ["native"],
            "expected a single native bridge")
    archives = [Path(name) for name in bridges[0]["filenames"] if name.endswith(".rlib")]
    require(len(archives) == 1, "missing or ambiguous native bridge archive")
    return archives[0].resolve(strict=True)


def members(archive: Path, *, windows: bool = False):
    """Yield individual ar payloads without merging equal basenames.

    Darwin uses extended names. GNU and COFF use different string table terminators.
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
                end = b"\0" if windows else b"/\n"
                require(offset == 0 or strings[offset-len(end):offset] == end, "invalid ar name boundary")
                name = strings[offset:strings.index(end, offset)]
            else:
                name = name.removesuffix(b"/")
            if not windows and name in (b"__.SYMDEF", b"__.SYMDEF SORTED", b"__.SYMDEF_64", b"__.SYMDEF_64 SORTED"):
                continue
            yield name.decode(), data


def check_members(archive: Path, objects: list[Path], *, windows_root: Optional[Path] = None) -> None:
    """Match each object exactly once, including both session.cpp.o files."""
    expected = defaultdict(list)
    for path in objects:
        key = PureWindowsPath(path.relative_to(windows_root)) if windows_root else path.name
        expected[key].append(path)
    require(expected, "empty object set")
    listed = coff.listing(archive) if windows_root else None
    rust = {}
    for name, data in members(archive, windows=windows_root is not None):
        if windows_root:
            listed[PureWindowsPath(name)] -= 1
            coff.check_object(data)
        if archive.suffix == ".rlib" and (name in ("lib.rmeta", "lib.rmeta-link")
                                         or name.startswith("ito_lt_sys-") and name.endswith(".rcgu.o")):
            if windows_root:
                require(name not in rust, "duplicate Rust archive member")
                rust[name] = data
            continue
        paths = expected.get(PureWindowsPath(name) if windows_root else name)
        leaf = PureWindowsPath(name).name
        require(paths, f"extra or duplicate native objects in {archive.name}: {leaf}")
        match = next((path for path in paths if data and path.read_bytes() == data), None)
        require(match is not None, f"wrong object in {archive.name}: {leaf}")
        paths.remove(match)
    require(not any(expected.values()), f"missing native object in {archive.name}")
    if windows_root:
        require(not any(listed.values()), "COFF librarian and member table disagree")
        if archive.suffix == ".rlib":
            coff.check_rust_members(archive, rust)


def audit(build: Path, commands: list[dict], messages: list[dict], *, windows: bool = False) -> None:
    """Match the CMake compilation database to each static library and the rlib."""
    upstream = []
    bridge = []
    sources = set()
    outputs = set()
    for entry in commands:
        if windows:
            source = msvc.resolve(Path(entry["directory"]), entry["file"])
            path = msvc.output(entry, source, build)
            require(path not in outputs, "duplicate MSVC object output")
            outputs.add(path)
        else:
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
        if not windows:
            command = shlex.split(entry["command"])
            names = [arg for flag, arg in zip(command, command[1:]) if flag == "-o"]
            require(len(names) == 1, "expected one native compiler output")
            path = (Path(entry["directory"]) / names[0]).resolve(strict=True)
        require(path.is_relative_to(build), "native object outside the selected build")
        objects.append(path)
    windows_root = build if windows else None
    check_members(build / ("lib/torrent-rasterbar.lib" if windows else "lib/libtorrent-rasterbar.a"),
                  upstream, windows_root=windows_root)
    check_members(build / ("lib/ito_lt.lib" if windows else "lib/libito_lt.a"),
                  bridge, windows_root=windows_root)
    check_members(bridge_bundle(messages), bridge + upstream, windows_root=windows_root)
    print(f"PASS: traced {len(sources)} native objects into one Rust archive")
