"""Pair direct PE imports and MSVC linker maps with the actual x64 executable.

A linked PE has no COFF function table. Only count functions with a concrete
address in that image's executable sections and an audited archive owner.
"""

from collections import Counter
from dataclasses import dataclass
from pathlib import Path
import re
from typing import Optional

from sources import require


SYSTEM = {
    "kernel32.dll", "ntdll.dll", "advapi32.dll", "bcrypt.dll", "bcryptprimitives.dll",
    "ws2_32.dll", "mswsock.dll", "iphlpapi.dll", "crypt32.dll", "userenv.dll",
    "api-ms-win-core-synch-l1-2-0.dll", "cldapi.dll", "msvcp140.dll",
    "vcruntime140.dll", "vcruntime140_1.dll",
}
ASAN = "clang_rt.asan_dynamic-x86_64.dll"
UCRT = {
    f"api-ms-win-crt-{module}-l1-1-0.dll" for module in (
        "conio", "convert", "environment", "filesystem", "heap", "locale", "math",
        "multibyte", "private", "process", "runtime", "stdio", "string", "time", "utility")
}


def libraries(output: str, sanitizer: Optional[str], *, managed=False) -> set[str]:
    """Every import descriptor must have a plain DLL name, including repeated DLLs."""
    lines = output.splitlines()
    require("File Type: EXECUTABLE IMAGE" in lines and "  Summary" in lines
            and output.count("Section contains the following imports:") == 1
            and "delay load" not in output.lower(), "invalid PE import table")
    names = set()
    tables = 0
    for index, line in enumerate(lines):
        if re.match(r"^    \S", line):
            require(index + 1 < len(lines) and re.fullmatch(
                r"\s+[0-9A-Fa-f]+ Import Address Table", lines[index + 1]),
                "invalid PE descriptor")
        if line.endswith("Import Address Table"):
            require(index and re.fullmatch(r"    [a-zA-Z0-9_.-]+\.[dD][lL][lL]", lines[index - 1]),
                    "invalid PE dependency")
            names.add(lines[index - 1].strip().lower())
            tables += 1
    require(tables and {"kernel32.dll", "vcruntime140.dll",
                        "api-ms-win-crt-runtime-l1-1-0.dll"}.issubset(names),
            "missing Windows runtime")
    require(sanitizer in (None, "", "address") and (ASAN in names) == (sanitizer == "address"),
            "incorrect MSVC sanitizer runtime")
    extra = {ASAN, "dbghelp.dll"} if sanitizer == "address" else set()
    if managed:
        # The Windows managed root uses SHGetKnownFolderPath and CoTaskMemFree.
        extra.update({"shell32.dll", "combase.dll"})
    require(names <= SYSTEM | UCRT | extra, "unexpected native dependencies")
    return names


@dataclass(frozen=True)
class Image:
    stem: str
    timestamp: int
    base: int
    # One-based PE section index -> RVA and length.
    code: dict[int, tuple[int, int]]


def image(binary: Path) -> Image:
    """Read only fixed-size headers, without invoking the Windows loader."""
    with binary.open("rb") as stream:
        def read(size: int) -> bytes:
            data = stream.read(size)
            require(len(data) == size, "truncated PE header")
            return data

        dos = read(64)
        require(dos[:2] == b"MZ", "missing DOS header")
        stream.seek(int.from_bytes(dos[60:64], "little"))
        header = read(24)
        count = int.from_bytes(header[6:8], "little")
        require(header[:6] == b"PE\0\0\x64\x86" and 0 < count <= 96, "expected an x64 PE image")
        optional = read(int.from_bytes(header[20:22], "little"))
        require(len(optional) >= 112 and optional[:2] == b"\x0b\x02", "expected PE32+")
        base = int.from_bytes(optional[24:32], "little")
        code = {}
        for number in range(1, count + 1):
            section = read(40)
            if int.from_bytes(section[36:40], "little") & 0x20000000:
                rva = int.from_bytes(section[12:16], "little")
                size = int.from_bytes(section[8:12], "little")
                code[number] = (rva, size)
        require(code, "missing executable PE section")
        return Image(binary.stem, int.from_bytes(header[8:12], "little"), base, code)


def link_map(binary: Path) -> tuple[Image, str]:
    """Only use the map written beside this Cargo or CMake image."""
    path = binary.with_suffix(".map")
    require(path.is_file(), "missing MSVC linker map")
    return image(binary), path.read_text(encoding="utf-8")


# Use exact MSVC decorated prefixes. The suffixes of overloaded functions
# encode parameter types and are intentionally not interpreted as substrings.
UPSTREAM = {
    "??0session@libtorrent@@": ("libtorrent::session::session()", "session"),
    "?send_packet@dht_tracker@dht@libtorrent@@": (
        "libtorrent::dht::dht_tracker::send_packet()", "ito_dht_tracker"),
}
DISK = {
    "?submit@Jobs@disk@native@ito@@": ("ito::native::disk::Jobs::submit()", "jobs"),
    "?upload@Interface@disk@native@ito@@": ("ito::native::disk::Interface::upload()", "upload"),
}


IO_API = {f"ito_lt_torrent_{method}" for method in (
    "have", "collect", "request_read", "cancel_read", "poll_read", "poll", "complete",
    "wait_disk", "post_stats", "disk_stats")}


def definition(name: str):
    if name == "?version@libtorrent@@YAPEBDXZ":
        return "libtorrent::version()", "version", "torrent-rasterbar"
    if name.startswith("ito_lt_") and "$" not in name:
        if name.startswith("ito_lt_session_"):
            source = "session"
        elif name in IO_API:
            source = "io_api"
        elif name in {"ito_lt_torrent_inspect_metainfo", "ito_lt_torrent_verify_piece",
                      "ito_lt_torrent_scan_piece", "ito_lt_torrent_copy_piece"}:
            source = "metainfo"
        elif name == "ito_lt_torrent_poll_pex":
            source = "pex_api"
        elif name == "ito_lt_tracker_peer_allowed" or name.startswith(("ito_lt_torrent_", "ito_lt_dht_")):
            source = "api"
        else:
            source = "abi"
        return name, source, "ito_lt"
    for prefix, (function, source) in UPSTREAM.items():
        if name.startswith(prefix):
            return function, source, "torrent-rasterbar"
    for prefix, (function, source) in DISK.items():
        if name.startswith(prefix):
            return function, source, "ito_lt"
    return None


def definitions(output: str, target: Image, bundle: Optional[Path]) -> Counter:
    """A matching function in an unrelated static library cannot satisfy a role."""
    stamp = re.findall(r"^ Timestamp is ([0-9a-fA-F]+) ", output, re.MULTILINE)
    address = re.findall(r"^ Preferred load address is ([0-9a-fA-F]+)$", output, re.MULTILINE)
    require(output.partition("\n")[0].strip() == target.stem and "Publics by Value" in output
            and len(stamp) == len(address) == 1 and int(stamp[0], 16) == target.timestamp
            and int(address[0], 16) == target.base, "MSVC map does not match the executable")
    functions = Counter()
    pattern = re.compile(r"^ ([0-9a-fA-F]{4}):([0-9a-fA-F]{8}) +(\S+) +"
                         r"([0-9a-fA-F]{16}) +f +(?:i +)?(.+)$", re.MULTILINE)
    for match in pattern.finditer(output):
        section, offset, name, absolute, owner = match.groups()
        found = definition(name)
        if not found:
            continue
        function, source, library = found
        if bundle:
            library = bundle.stem
        require(re.fullmatch(re.escape(library) + ":" + source + r"\.cpp\.obj", owner),
                "incorrect static function owner")
        start, length = target.code.get(int(section, 16), (0, 0))
        location = int(offset, 16)
        require(location < length and int(absolute, 16) == target.base + start + location,
                "function outside executable section")
        functions[function] += 1
    return functions
