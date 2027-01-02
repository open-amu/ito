"""Inspect direct dependencies and static function definitions without running a binary."""

import argparse
from collections import Counter
import os
import re
import subprocess
import sys
from pathlib import Path
from typing import Optional

import apple_trust
import coff
import pe

MACOS = {
    "/usr/lib/libSystem.B.dylib",
    "/usr/lib/libc++.1.dylib",
    "/usr/lib/libiconv.2.dylib",
    # Upstream's ip_notifier uses these two system frameworks.
    "/System/Library/Frameworks/CoreFoundation.framework/Versions/A/CoreFoundation",
    "/System/Library/Frameworks/SystemConfiguration.framework/Versions/A/SystemConfiguration",
}
LINUX = {
    "libc.so.6", "libgcc_s.so.1", "libstdc++.so.6", "libm.so.6",
    "libpthread.so.0", "libdl.so.2", "librt.so.1",
}
# Permit a DT_NEEDED loader only after checking its exact PT_INTERP path.
SYSTEM_INTERPRETERS = {
    "/lib64/ld-linux-x86-64.so.2",
    "/lib/ld-linux-aarch64.so.1",
}
SANITIZERS = {
    "address": (r"libasan\.so\.\d+", "__asan_init"),
    "undefined": (r"libubsan\.so\.\d+", "__ubsan_handle_type_mismatch_v1"),
}


def macos_libraries(output: str) -> set[str]:
    """Check install names including the system prefix, even for libc++."""
    lines = output.splitlines()
    if not lines or not lines[0].endswith(":"):
        raise ValueError("missing Mach-O header")
    names = set()
    for line in lines[1:]:
        match = re.fullmatch(r"\s+(.+) \(compatibility version .+\)", line)
        if not match:
            raise ValueError("invalid Mach-O dependency")
        names.add(match.group(1))
    if "/usr/lib/libSystem.B.dylib" not in names:
        raise ValueError("missing macOS runtime")
    return names


def linux_libraries(output: str) -> list[str]:
    """Use the ELF dynamic section so no loader environment can hide a dependency."""
    names = []
    for line in output.splitlines():
        if "(NEEDED)" in line:
            match = re.search(r"\(NEEDED\)\s+Shared library: \[([^\]]+)\]\s*$", line)
            if not match:
                raise ValueError("invalid ELF dependency")
            names.append(match.group(1))
    if "libc.so.6" not in names:
        raise ValueError("missing Linux runtime")
    return names


def definitions(symbols: str) -> Counter:
    """Only accept functions defined in the image, including local text symbols."""
    return Counter(re.findall(r"^[0-9a-fA-F]+ [Tt] (.+)$", symbols, flags=re.MULTILINE))


def check_session_plugins(imports: str) -> None:
    """Inspect only the bridge's imports. The upstream archive always defines
    smart_ban, whose force_copy reads would enter our peer upload path.
    """
    if re.search(r"^\s*(?:U\s+)?_k?Sec\S+$", imports, re.MULTILINE):
        raise ValueError("unexpected Security API in native bridge")
    if "::create_smart_ban_plugin(" in imports or "::read_session_params(" in imports:
        raise ValueError("bridge can load the smart_ban plugin")
    if "::create_ut_pex_plugin(" in imports:
        raise ValueError("built-in PEX plugin bypasses the managed roster")

    # Default construction and the settings-only overload install smart_ban.
    # A copied or moved configuration keeps its existing explicit plugin list.
    sessions = re.findall(r"::session::session\((.*)\)", imports)
    params = re.findall(r"::session_params::session_params\((.*)\)", imports)
    if not sessions or any("::session_params" not in args for args in sessions):
        raise ValueError("session must start with explicit plugin configuration")
    initial = [args for args in params if "::session_params" not in args]
    if not initial or any("::plugin>" not in args for args in initial):
        raise ValueError("session parameters must specify the plugin list")


def unix_libraries(platform: str, libraries: str, functions: Counter,
                   sanitizer: Optional[str], managed: bool) -> set[str]:
    if platform == "darwin":
        dependencies = macos_libraries(libraries)
        permitted = MACOS
        if managed:
            permitted = permitted | {apple_trust.FRAMEWORK}
    elif platform == "linux":
        needed = linux_libraries(libraries)
        dependencies = set(needed)
        permitted = LINUX
        interpreters = re.findall(r"\[Requesting program interpreter: ([^\]]+)\]", libraries)
        if len(interpreters) == 1 and interpreters[0] in SYSTEM_INTERPRETERS:
            permitted = permitted | {Path(interpreters[0]).name}
    else:
        raise ValueError("unsupported native target")

    for mode, (library, marker) in SANITIZERS.items():
        runtimes = {name for name in dependencies if re.fullmatch(library, name)}
        if mode == sanitizer:
            if platform != "linux" or not (runtimes or marker in functions):
                raise ValueError("missing Linux sanitizer runtime")
            permitted = permitted | runtimes
        elif runtimes or marker in functions:
            raise ValueError("unexpected sanitizer runtime")
    if platform == "linux" and sanitizer == "address":
        pattern, _ = SANITIZERS["address"]
        if any(re.fullmatch(pattern, name) for name in needed) and not re.fullmatch(pattern, needed[0]):
            raise ValueError("ASan must be the first dynamic dependency")
    unexpected = dependencies - permitted
    if unexpected:
        names = sorted(Path(name).name for name in unexpected)
        raise ValueError("unexpected native dependencies: " + ", ".join(names))
    return dependencies


def check_linkage(platform: str, libraries: str, symbols: str,
                  sanitizer: Optional[str] = None, *, peer: bool = False,
                  managed: bool = False, managed_peer: bool = False,
                  benchmark: bool = False, profile_benchmark: bool = False,
                  disk: bool = False, discovery: bool = False,
                  offline_benchmark: bool = False, image: Optional[pe.Image] = None,
                  bridge_bundle: Optional[Path] = None, bindings: str = "") -> set[str]:
    """Return the verified direct dependencies, or fail on a mismatched build."""
    if offline_benchmark and any((peer, managed, managed_peer, benchmark, disk, discovery)):
        raise ValueError("ambiguous offline benchmark role")
    if profile_benchmark:
        if platform != "darwin" or any((peer, managed, managed_peer, benchmark, disk, discovery, offline_benchmark)):
            raise ValueError("unexpected profile capacity image")
    if platform == "win32":
        if image is None or (bridge_bundle and peer) or (benchmark and not bridge_bundle):
            raise ValueError("missing PE evidence or inconsistent archive role")
        dependencies = pe.libraries(libraries, sanitizer, managed=managed or managed_peer or benchmark)
        functions = pe.definitions(symbols, image, bridge_bundle)
        if peer and any(name.startswith("ito_lt_") for name in functions):
            raise ValueError("expected an independent static libtorrent session")
    else:
        functions = definitions(symbols)
        dependencies = unix_libraries(platform, libraries, functions, sanitizer, managed or profile_benchmark)
        if profile_benchmark:
            apple_trust.check(dependencies, functions, symbols, bindings)

    prefix = "_" if platform == "darwin" else ""
    session = any(name.startswith("libtorrent::session::session(") for name in functions)
    bridge = prefix + "ito_lt_abi_version"
    api = {prefix + "ito_lt_session_" + method for method in ("open", "close", "post_stats", "poll")}
    if peer:
        if bridge in functions or api.intersection(functions) or not session:
            raise ValueError("expected an independent static libtorrent session")
        return dependencies
    if bridge not in functions:
        raise ValueError("missing static ABI bridge")
    if "libtorrent::version()" not in functions:
        raise ValueError("missing static libtorrent version")
    # Count the two version symbols, avoiding constructor aliases.
    if functions[bridge] != 1 or functions["libtorrent::version()"] != 1:
        raise ValueError("duplicate static bridge or libtorrent implementation")
    # Do not count compiler-generated cold fragments as separate senders.
    senders = sum(count for name, count in functions.items()
                  if name.startswith("libtorrent::dht::dht_tracker::send_packet(")
                  and name.endswith(")"))
    if session and senders != 1:
        raise ValueError("expected one DHT sender in the shared libtorrent implementation")
    if discovery:
        api = {prefix + "ito_lt_dht_" + method for method in
               ("open", "close", "inspect", "query", "poll", "release")}
    if disk:
        for method in ("Jobs::submit", "Interface::upload"):
            if not any(name.startswith(f"ito::native::disk::{method}(") for name in functions):
                raise ValueError("missing managed disk implementation")
        return dependencies
    if managed or managed_peer:
        methods = {"close", "inspect", "select", "pause", "paused", "have", "poll",
                   "complete", "reset", "recheck", "request_read", "poll_read", "cancel_read", "collect"}
        methods.update({"open_loopback", "open_swarm", "swarm", "connected_peers", "set_upload",
                        "load_magnet", "start",
                        "capture", "restart_piece", "restart_ready"} if managed_peer
                       else {"open", "load", "inspect_metainfo", "verify_piece", "scan_piece", "copy_piece", "piece", "post_stats",
                             "configure_transport", "inspect_transport", "open_trackers",
                             "tracker_route", "inspect_route", "tracker_identity", "connect_peers",
                             "discard_candidates"})
        api = {prefix + "ito_lt_torrent_" + method for method in methods}
    if offline_benchmark:
        # Control and reselection supply their own metainfo and payload.
        # Release linking drops the unused swarm constructor and transfer entry.
        methods = ("open", "load", "inspect_metainfo", "piece", "select", "pause", "paused", "inspect",
                   "poll", "complete", "reset", "recheck", "close")
        api = {prefix + "ito_lt_torrent_" + method for method in methods}
    if benchmark or profile_benchmark:
        # Release linking drops unused controls.
        methods = ("open_swarm", "load_magnet", "start", "inspect", "poll", "complete", "close")
        if profile_benchmark:
            methods += ("open_trackers", "inspect_metainfo", "load", "capture", "restart_piece",
                        "recheck", "tracker_route", "tracker_identity", "connect_peers", "discard_candidates")
        api = {prefix + "ito_lt_torrent_" + method for method in methods}
    if not session or not api.issubset(functions):
        raise ValueError("missing static session bridge")
    return dependencies


def inspect(*args: str) -> str:
    """Use stable tool output regardless of the host locale."""
    return subprocess.check_output(args, env={**os.environ, "LC_ALL": "C"}, text=True)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--sanitizer", choices=SANITIZERS)
    parser.add_argument("--bridge-bundle", type=Path)
    role = parser.add_mutually_exclusive_group()
    role.add_argument("--peer", action="store_true")
    role.add_argument("--managed", action="store_true")
    role.add_argument("--managed-peer", action="store_true")
    role.add_argument("--disk", action="store_true")
    role.add_argument("--benchmark", action="store_true")
    role.add_argument("--profile-benchmark", action="store_true")
    role.add_argument("--offline-benchmark", action="store_true")
    args = parser.parse_args()
    if args.profile_benchmark and not re.fullmatch(r"network_capacity-[0-9a-f]+", args.binary.name):
        raise ValueError("unexpected profile capacity executable")
    binary = str(args.binary.resolve(strict=True))
    image = None
    if sys.platform == "win32":
        if args.bridge_bundle and (not args.bridge_bundle.is_file()
                                   or not re.fullmatch("libito_lt_sys-[0-9a-f]+[.]rlib",
                                                       args.bridge_bundle.name)):
            raise ValueError("unexpected MSVC bridge archive")
        libraries = coff.inspect("dumpbin.exe", "/imports", Path(binary))
        image, symbols = pe.link_map(Path(binary))
    elif sys.platform == "darwin":
        libraries = inspect("otool", "-L", binary)
    elif sys.platform == "linux":
        libraries = inspect("readelf", "--wide", "--program-headers", "--dynamic", binary)
    else:
        raise ValueError("unsupported native target")
    if sys.platform != "win32":
        if args.bridge_bundle:
            raise ValueError("unexpected MSVC bundle")
        symbols = inspect("nm", "-C", binary)
    if sys.platform == "linux":
        import v2_leaf
        required = args.managed or args.managed_peer or args.disk or args.benchmark or args.binary.name == "probe_client"
        v2_leaf.check_image(symbols, inspect("nm", "-D", binary), required)
    bindings = inspect("nm", "-um", binary) if sys.platform == "darwin" and args.profile_benchmark else ""
    dependencies = check_linkage(sys.platform, libraries, symbols,
                                 args.sanitizer, bindings=bindings, peer=args.peer, managed=args.managed,
                                 managed_peer=args.managed_peer, benchmark=args.benchmark,
                                 profile_benchmark=args.profile_benchmark,
                                 offline_benchmark=args.offline_benchmark, disk=args.disk,
                                 image=image, bridge_bundle=args.bridge_bundle)
    print(f"PASS: {args.binary.name} static symbols with " + ", ".join(sorted(dependencies)))


if __name__ == "__main__":
    try:
        main()
    except (OSError, subprocess.CalledProcessError, ValueError) as error:
        sys.exit(f"FAIL: {error}")
