"""Use the x64 development shell for Rust and CMake, including the map audit."""

import os
from pathlib import Path
import shutil
import subprocess
import sys

import asio_source
from sources import BRIDGE, CACHE, ROOT, load, require


HOST = "x86_64-pc-windows-msvc"


def check_links(links: list[str], sanitizer: str) -> None:
    """A nonbundled static library leaves no member in the rlib and no DLL import."""
    require(sanitizer in ("", "address"), "unsupported MSVC sanitizer")
    libraries = ["dylib=" + name for name in
                 ("bcrypt", "mswsock", "ws2_32", "iphlpapi", "crypt32", "advapi32")]
    if sanitizer:
        libraries.extend(("dylib=clang_rt.asan_dynamic-x86_64", "dylib=dbghelp",
                          "static:-bundle=clang_rt.asan_dynamic_runtime_thunk-x86_64"))
    require(links[:2] == ["static=ito_lt", "static=torrent-rasterbar"]
            and sorted(links[2:]) == sorted(libraries), "unexpected MSVC bridge libraries")


def configure(host: str, sanitizer: str) -> None:
    """Fail before Cargo builds an unauditable binary. Never edit machine settings."""
    require(host == HOST and sanitizer in ("", "address"), "expected Windows x64 MSVC or MSVC ASan")
    require(os.environ.get("INCLUDE") and os.environ.get("LIB"),
            "use an x64 Visual Studio developer shell")
    toolset = set()
    for name in ("cl.exe", "link.exe", "lib.exe", "dumpbin.exe"):
        path = shutil.which(name)
        require(path, f"missing developer tool: {name}")
        toolset.add(Path(path).resolve().parent)
    require(len(toolset) == 1, "use one MSVC toolset for compilation, linking and inspection")
    require(shutil.which("ninja.exe"), "missing developer tool: ninja.exe")
    for name in ("CL", "_CL_", "LINK", "_LINK_"):
        os.environ.pop(name, None)
    python = Path(os.environ.setdefault("PYTHON3", sys.executable))
    require(python.is_absolute() and python.is_file(), "PYTHON3 must be an absolute executable path")
    # Cargo gives encoded flags priority over RUSTFLAGS and target-specific flags.
    # Append the map request at the active level so user flags stay visible.
    target = "CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS"
    if "CARGO_ENCODED_RUSTFLAGS" in os.environ:
        key, separator = "CARGO_ENCODED_RUSTFLAGS", "\x1f"
    else:
        key, separator = ("RUSTFLAGS" if "RUSTFLAGS" in os.environ else target), " "
    flags = os.environ.get(key, "")
    os.environ[key] = (flags + separator if flags else "") + "-Clink-arg=/MAP"
    if sanitizer:
        require(shutil.which("clang_rt.asan_dynamic-x86_64.dll", mode=os.F_OK),
                "use the x64 MSVC AddressSanitizer runtime")
        os.environ["ASAN_OPTIONS"] = "halt_on_error=1"


def check_includes(build: Path) -> None:
    """A successful compile with a misdecoded /showIncludes prefix records zero headers."""
    target = "CMakeFiles/ito_lt.dir/cpp/abi.cpp.obj"
    report = subprocess.check_output(["ninja", "-C", str(build), "-t", "deps", target], text=True)
    lines = report.splitlines()
    require(lines and lines[0].startswith(target + ": #deps ") and lines[0].endswith("(VALID)"),
            "missing or stale MSVC dependencies")
    headers = {(build / line.strip()).resolve() for line in lines[1:] if line.strip()}
    require((ROOT / BRIDGE / "include/ito_lt.h").resolve() in headers,
            "MSVC did not track the bridge header")
    require((ROOT / "limits/bt_session_slots.inc").resolve() in headers,
            "MSVC did not track the download slot limit")


def check_asio(build: Path, *, probes: bool = False) -> None:
    """Check actual /showIncludes dependencies as well as the declared search order."""
    boost = (CACHE / load()["boost"]["directory"]).resolve()
    asio_source.verify_overlay(build, boost)
    # The library is built before the tests. Cached test objects may still
    # refer to an old overlay until the independent ito_lt_checks build.
    if probes:
        required = {"probe/CMakeFiles/probe_seed.dir/fixture/seed.cpp.obj",
                    "tests/native/CMakeFiles/ito_lt_transport.dir/transport.cpp.obj"}
    else:
        required = {"CMakeFiles/ito_lt.dir/cpp/session/network.cpp.obj",
                    "vendor/libtorrent/CMakeFiles/torrent-rasterbar.dir/__/__/ito_session_impl.cpp.obj"}
    factory = build / asio_source.OVERLAY / asio_source.HEADER
    header = boost / "boost/asio/detail/socket_ops.hpp"
    iocp = boost / asio_source.IOCP
    names = (factory.name, header.name, iocp.name)
    report = subprocess.check_output(["ninja", "-C", str(build), "-t", "deps"], encoding="utf-8")
    for section in report.strip().split("\n\n"):
        record, _, lines = section.partition("\n")
        target, _, status = record.partition(": #deps ")
        # The optional playback benchmark is outside ito_lt_checks.
        if target.startswith("probe/playback/") or target.startswith(("tests/", "probe/")) != probes:
            continue
        found = [(build / line.strip()).resolve() for line in lines.splitlines()
                 if line.lower().endswith(names)]
        if not found and target not in required:
            continue
        expected = [factory, header]
        if target in required or iocp in found:
            expected.append(iocp)
        require(status.endswith("(VALID)") and sorted(found) == sorted(expected),
                "missing, stale or shadowed Asio dependency")
        required.discard(target)
    require(not required, "missing MSVC Asio consumer")
