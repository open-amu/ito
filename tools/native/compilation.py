"""Audit the commands emitted for the bridge, upstream library and C consumers."""

import json
import os
import shlex
import sys
from pathlib import Path
from typing import Optional

import dht_source
import handshake_source
import msvc
import peer_source
import provenance
import v2_leaf
from linkage import check_session_plugins, inspect
from sources import BRIDGE, CACHE, ROOT, load, require

REQUIRED = {
    "-DTORRENT_NO_DEPRECATE",
    "-DTORRENT_DISABLE_MUTABLE_TORRENTS",
    "-DTORRENT_USE_I2P=0", "-fexceptions",
}
FORBIDDEN = {
    "-DTORRENT_DISABLE_ENCRYPTION",
    "-DTORRENT_USE_OPENSSL", "-DTORRENT_USE_LIBCRYPTO", "-DTORRENT_USE_GNUTLS",
    "-DTORRENT_USE_LIBGCRYPT", "-DTORRENT_DISABLE_EXTENSIONS",
    "-DTORRENT_DISABLE_STREAMING", "-DTORRENT_BUILDING_SHARED", "-DTORRENT_LINKING_SHARED",
    "-DTORRENT_DISABLE_LOGGING", "-fno-exceptions",
}
CHECKS = {"TORRENT_USE_ASSERTS", "TORRENT_USE_INVARIANT_CHECKS"}
UPSTREAM_PRIVATE = {"-DTORRENT_BUILDING_LIBRARY", "-DBOOST_EXCEPTION_DISABLE",
                    "-DBOOST_ASIO_HAS_STD_CHRONO"}


def public_abi(command: str, headers: Path, overlay: Optional[Path] = None, *,
               windows_dir: Optional[Path] = None) -> tuple[str, ...]:
    """The pinned library publishes its own headers and ABI definitions.

    CMake propagates its PUBLIC options to every C++ consumer. Exclude only
    the upstream PRIVATE settings which are not part of that interface.
    """
    if windows_dir is None:
        flags = shlex.split(command)
        includes = []
        for index, flag in enumerate(flags):
            if flag.startswith("-I"):
                includes.append(Path(flag[2:] or flags[index + 1]).resolve())
    else:
        flags = msvc.flags(command)
        includes = msvc.includes(flags, windows_dir)
    # The single audited session header must come before the vendor tree.
    # No other include root may replace any part of libtorrent's definition.
    ordered = [overlay, headers] if overlay else [headers]
    require([root for root in includes if root in ordered] == ordered
            and not any((root / "libtorrent").exists() for root in includes if root not in ordered)
            and not any(arg.startswith(("-include", "-imacros", "-iquote", "@")) for arg in flags),
            "missing or shadowed pinned libtorrent headers")
    private = UPSTREAM_PRIVATE.copy()
    prefixes = ("TORRENT_", "BOOST_", "_GLIBCXX_", "_LIBCPP_")
    if windows_dir is not None:
        # Compare every public definition on MSVC, including the Windows SDK
        # level. The two Ito session limits are private to bridge consumers.
        prefixes = ("",)
        private.update(arg for arg in flags if arg.startswith(("-DITO_LT_SESSION_CONNECTIONS=",
                                                              "-DITO_LT_SESSION_RATE=")))
    definitions = [arg for arg in flags if arg not in private and
                   (arg.startswith(("-std=", "-std:")) or
                    (arg[:2] in {"-D", "-U"} and arg[2:].startswith(prefixes)))]
    names = [arg[2:].split("=", 1)[0] for arg in definitions]
    require(len(names) == len(set(names)) and "TORRENT_ABI_VERSION" not in names
            and not any(arg.startswith("-U") for arg in definitions),
            "overridden native ABI definition")
    return tuple(sorted(definitions))


def check_flags(command: str, boost: Path, sanitizer: str, *, cpp: bool,
                owned: bool = False, windows_dir: Optional[Path] = None) -> None:
    if windows_dir is not None:
        flags = msvc.flags(command)
        msvc.check_options(flags, sanitizer, cpp=cpp, owned=owned)
        if owned:
            require(not UPSTREAM_PRIVATE.intersection(arg.split("=", 1)[0] for arg in flags),
                    "upstream private definition on an Ito target")
        required = REQUIRED - {"-fexceptions"}
        includes = msvc.includes(flags, windows_dir)
    else:
        flags = shlex.split(command)
        require(("-Werror" in flags) == owned, "warnings-as-errors must be scoped to Ito targets")
        if owned:
            require({"-Wall", "-Wextra", "-Wpedantic"}.issubset(flags)
                    and not any(f == "-w" or f.startswith("-Wno-error") for f in flags),
                    "Ito warnings disabled")
        instrumentation = [flag for flag in flags if flag.startswith(("-fsanitize=", "-fno-sanitize="))]
        expected = [f"-fsanitize={sanitizer}"] if sanitizer else []
        require(instrumentation == expected, "incorrect native sanitizer instrumentation")
        if sanitizer:
            require("-fno-sanitize-recover=all" in flags, "sanitizer failures must be fatal")
        required = REQUIRED
        includes = [Path(arg).resolve() for key, arg in zip(flags, flags[1:]) if key == "-isystem"]
    if cpp:
        configured = [flag for flag in flags if flag.startswith(("-D", "-U"))
                      and flag[2:].split("=", 1)[0] in CHECKS]
        expected_checks = [f"-D{name}=1" for name in CHECKS] if sanitizer else []
        require(sorted(configured) == sorted(expected_checks), "incorrect upstream checks")
        # Discovery and transfer share one DHT-capable ABI. A definition
        # with value zero still disables declarations under #ifndef.
        require(not {"-D", "-U"}.intersection(flags)
                and not any(arg[:2] in {"-D", "-U"} and arg[2:].split("=", 1)[0]
                            == "TORRENT_DISABLE_DHT" for arg in flags),
                "unexpected DHT configuration")
        require(required.issubset(flags) and not FORBIDDEN.intersection(
            flag.split("=", 1)[0] for flag in flags), "unexpected libtorrent features")
        require(boost in includes, "missing pinned Boost include directory")
    if windows_dir is not None:
        msvc.check_asio(flags, includes, windows_dir, boost, cpp=cpp)


def audit(build: Path, sanitizer: str, messages: list[dict]) -> None:
    commands = json.loads((build / "compile_commands.json").read_text(encoding="utf-8"))
    expected = {
        "cpp/discovery/api.cpp", "cpp/discovery/session.cpp", "cpp/discovery/operations.cpp",
        *dht_source.ORIGINALS,
        handshake_source.GENERATED, handshake_source.PEER_LIST,
        "cpp/abi.cpp", "cpp/session.cpp", "cpp/session/network.cpp",
        "cpp/torrent/api.cpp", "cpp/torrent/io_api.cpp", "cpp/torrent/readback.cpp", "cpp/torrent/metainfo.cpp",
        "cpp/torrent/tracker.cpp", "cpp/torrent/tracker/api.cpp", "cpp/torrent/tracker/roster.cpp",
        "cpp/torrent/tracker/rotation.cpp", "cpp/torrent/tracker/pex.cpp", "cpp/torrent/tracker/pex_api.cpp",
        "cpp/torrent/swarm.cpp", "cpp/torrent/transport.cpp", "cpp/torrent/withdrawal.cpp",
        "tests/native/transport.cpp",
        "cpp/disk/disk.cpp", "cpp/disk/interface.cpp", "cpp/disk/jobs.cpp", "cpp/disk/transfer.cpp",
        "cpp/disk/upload.cpp",
        "tests/native/disk.cpp", "tests/native/torrent.cpp", "vendor/libtorrent/src/version.cpp",
        "vendor/libtorrent/src/pe_crypto.cpp", peer_source.GENERATED,
        "vendor/libtorrent/deps/try_signal/try_signal.cpp",
        "probe/contention/main.cpp", "probe/fixture/seed.cpp", "probe/client/main.cpp", "probe/client/segment.cpp",
        "probe/disk/interface.cpp",
        "probe/disk/recovery.cpp", "probe/disk/recheck.cpp",
        "probe/fixture/address.cpp", "probe/fixture/scale.cpp", "probe/disk/tests/main.cpp",
        "tests/native/abi.c", "tests/native/incompatible.cpp", "tests/native/session.cpp",
    }
    windows = sys.platform == "win32"
    if windows:
        require(not any(os.getenv(name) for name in ("CL", "_CL_")), "unexpected MSVC environment flags")
        expected.update(("tests/native/ipv6_protection.cpp", "probe/disk/windows.cpp"))
    elif sys.platform in ("linux", "darwin"):
        expected.update({
            "probe/seeding/disk.cpp", "probe/seeding/disk/interface.cpp", "probe/seeding/disk/worker.cpp",
            "probe/seeding/disk/test.cpp", "probe/seeding/download.cpp", "probe/seeding/main.cpp",
            "probe/seeding/observe.cpp", "probe/seeding/session.cpp",
        })
    boost = (CACHE / load()["boost"]["directory"]).resolve()
    headers = (ROOT / BRIDGE / "vendor/libtorrent/include").resolve(strict=True)
    overlay = handshake_source.verify_overlay(build)
    interfaces = set()
    for entry in commands:
        windows_dir = Path(entry["directory"]) if windows else None
        require(not windows or windows_dir == build, "unexpected MSVC build directory")
        path = msvc.resolve(windows_dir, entry["file"]) if windows else Path(entry["file"]).resolve()
        require(path != peer_source.ORIGINAL, "unmarked peer disk reads")
        require(path not in (handshake_source.ORIGINAL, handshake_source.PEERS),
                "unguarded peer protocol")
        require(path not in dht_source.ORIGINALS.values(), "unguarded discovery implementation")
        if path.parent == build and path.name in dht_source.ORIGINALS:
            dht_source.verify_copy(path)
            source = Path(path.name)
        elif path.parent == build and path.name in (handshake_source.GENERATED, handshake_source.PEER_LIST):
            handshake_source.verify_copy(path)
            source = Path(path.name)
        elif path == build / peer_source.GENERATED:
            peer_source.verify_copy(path, peer_source.ORIGINAL.read_bytes())
            source = Path(peer_source.GENERATED)
        else:
            source = path.relative_to(ROOT / BRIDGE)
        expected.discard(source.as_posix())
        cpp = source.suffix.lower() in msvc.CPP_SUFFIXES if windows else source.suffix == ".cpp"
        if cpp:
            interfaces.add(public_abi(entry["command"], headers, overlay, windows_dir=windows_dir))
        check_flags(entry["command"], boost, sanitizer, cpp=cpp,
                    owned=source.parts[0] in {"cpp", "probe", "tests"}, windows_dir=windows_dir)
    require(not expected, "missing native compilation units: " + ", ".join(sorted(expected)))
    require(len(interfaces) == 1, "inconsistent public libtorrent ABI")
    provenance.audit(build, commands, messages, windows=windows)
    if windows:
        import coff
        import windows_build
        windows_build.check_includes(build)
        windows_build.check_asio(build)
        imports = coff.bridge_imports(build / "lib/ito_lt.lib")
    else:
        imports = inspect("nm", "-u", "-C", str(build / "lib/libito_lt.a"))
    check_session_plugins(imports)
    if sys.platform == "linux":
        v2_leaf.check_dependency(messages)
        require(any(line.split() == ["U", v2_leaf.SYMBOL] for line in imports.splitlines()),
                "native disk does not import the private leaf")
        v2_leaf.archive_owner(provenance.bridge_bundle(messages), "ito_lt_sys")
    print(f"PASS: verified {len(commands)} native compile commands")
