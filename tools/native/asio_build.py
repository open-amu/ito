"""Audit the one Asio socket factory used by both libraries and their peers."""

import json
from pathlib import Path
import shlex
import sys

import asio_source
from sources import CACHE, load, require


def unix_includes(options: list[str]) -> list[Path]:
    """Unix compilers search user roots before all system roots."""
    user, system = [], []
    for index, option in enumerate(options):
        if option.startswith("-I"):
            root = option[2:] or options[index + 1]
            user.append(Path(root).resolve())
        elif option.startswith("-isystem"):
            require(option == "-isystem", "unexpected Boost system include syntax")
            system.append(Path(options[index + 1]).resolve())
    require(not any((root / "boost").exists() for root in user), "shadowed Boost headers")
    return system


def check_search(options: list[str], search: list[Path], build: Path, boost: Path, *, cpp: bool) -> None:
    """Only the single checked socket implementation may precede pinned Boost."""
    roots = [build / asio_source.OVERLAY, boost]
    require((not cpp or [path for path in search if path in roots] == roots)
            and not any((path / "boost").exists() for path in search if path not in roots),
            "missing, shadowed or reordered Boost socket headers")
    overrides = {"-DBOOST_ASIO_DISABLE_IOCP", "-DBOOST_ASIO_SEPARATE_COMPILATION",
                 "-DBOOST_ASIO_DYN_LINK", "-DBOOST_ASIO_DETAIL_SOCKET_OPS_IPP",
                 "-DWSASocketW", "-DWSA_FLAG_NO_HANDLE_INHERIT", "-Dsocket", "-Daccept",
                 "-Daccept4", "-Dfcntl", "-DSOCK_CLOEXEC", "-DFD_CLOEXEC",
                 "-D__linux__", "-U__linux__", "-D__APPLE__", "-U__APPLE__"}
    require(not overrides.intersection(arg.split("=", 1)[0] for arg in options),
            "overridden Asio socket implementation")


def _headers(entry: dict) -> list[Path]:
    flags = shlex.split(entry["command"])
    outputs = [name for flag, name in zip(flags, flags[1:]) if flag == "-o"]
    require(len(outputs) == 1, "unexpected Asio compiler output")
    directory = Path(entry["directory"])
    record = (directory / (outputs[0] + ".d")).resolve()
    require(record.is_relative_to(directory) and record.is_file(), "missing Asio dependency record")
    found = []
    # Make escapes spaces in include roots. Either compiler can report
    # multiple headers per line or a continuation after the first one.
    with record.open(encoding="utf-8") as stream:
        for line in stream:
            if "socket_ops." not in line:
                continue
            for word in line.replace("\\ ", "\0").split():
                if word.endswith(("socket_ops.hpp", "socket_ops.ipp")):
                    name = word.replace("\0", " ").replace("\\#", "#").replace("$$", "$")
                    found.append((directory / name).resolve())
    return sorted(found)


def check_make(build: Path, boost: Path, *, probes: bool = False) -> None:
    """Read dependencies emitted by the current Unix Makefiles build only."""
    asio_source.verify_overlay(build, boost)
    expected = sorted([build / asio_source.OVERLAY / asio_source.HEADER,
                       boost / "boost/asio/detail/socket_ops.hpp"])
    required = {"seed.cpp", "transport.cpp"} if probes else {"network.cpp", "ito_session_impl.cpp"}
    for entry in json.loads((build / "compile_commands.json").read_text(encoding="utf-8")):
        source = Path(entry["file"])
        folder = Path(entry["directory"]).relative_to(build)
        # The optional playback benchmark is outside ito_lt_checks.
        if source.suffix != ".cpp" or folder.is_relative_to("probe/playback"):
            continue
        if (folder.is_relative_to("tests") or folder.is_relative_to("probe")) != probes:
            continue
        found = _headers(entry)
        if found or source.name in required:
            require(found == expected, "missing or shadowed Asio dependency")
            required.discard(source.name)
    require(not required, "missing Asio consumer")


def check_dependencies(build: Path, *, probes: bool = False) -> None:
    """The Cargo build and the later ito_lt_checks target own different objects."""
    if sys.platform == "win32":
        import windows_build
        windows_build.check_asio(build, probes=probes)
    else:
        check_make(build, (CACHE / load()["boost"]["directory"]).resolve(), probes=probes)
