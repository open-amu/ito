"""Use the MSVC librarian and symbol table to check the contents of x64 static archives."""

from collections import Counter
import os
from pathlib import Path, PureWindowsPath
import re
import struct
import subprocess
from typing import Iterable

from sources import require


def inspect(tool: str, operation: str, path: Path) -> str:
    """Keep the parser independent of the Visual Studio display language."""
    return subprocess.check_output(
        [tool, "/nologo", operation, str(path)], text=True,
        env={**os.environ, "VSLANG": "1033"},
    )


def listing(archive: Path) -> Counter:
    """lib.exe lists the Rust metadata too. Never collapse duplicate members into a set."""
    names = inspect("lib.exe", "/list", archive)
    return Counter(PureWindowsPath(line) for line in names.splitlines() if line.strip())


def check_object(data: bytes) -> None:
    """MSVC /bigobj has its own class ID. A short DLL import record has the same signature."""
    regular = (len(data) >= 20 and data[:2] == b"\x64\x86"
               and data[2:4] != b"\0\0" and data[16:18] == b"\0\0")
    big = (len(data) >= 56 and data[:8] == b"\0\0\xff\xff\x02\0\x64\x86"
           and data[12:28] == bytes.fromhex("c7a1bad1eebaa94baf20faf66aa4dcb8"))
    require(regular or big, "expected an x64 COFF object")


def metadata_section(data: bytes, *, link: bool) -> bytes:
    """The pinned rustc emits one non-executable section and a single @feat.00 symbol."""
    label = b"/4" if link else b".rmeta"
    strings = b".rmeta-link\0" if link else b""
    # The long section name starts just after the four-byte string table size.
    tail = struct.pack("<8sIhHBBI", b"@feat.00", 0, -1, 0, 3, 0, 4 + len(strings)) + strings
    end = len(data) - len(tail)
    require(end > 60 and data[end:] == tail, "invalid Rust metadata symbol or string table")
    header = struct.pack("<HHIIIHH", 0x8664, 1, 0, end, 1, 0, 0)
    section = struct.pack("<8sIIIIIIHHI", label, 0, 0, end - 60, 60, 0, 0, 0, 0, 0x100800)
    require(data[:60] == header + section, "invalid Rust metadata section")
    return data[60:end]


def check_unit(name: str, data: bytes, crate: str) -> None:
    """Match the crate hash and the COFF .file symbol for regular and incremental units."""
    unit = re.fullmatch(re.escape(crate) + r"\.(?:(ito_lt_sys\.[0-9a-f]{16}-cgu\.[0-9]+)"
                        r"|([a-z0-9]{25})\.[a-z0-9]{7})\.rcgu\.o", name)
    require(unit is not None, "foreign Rust codegen unit")
    require(len(data) >= 20 and data[:2] == b"\x64\x86", "invalid Rust COFF unit")
    sections, _, start, count = struct.unpack_from("<HIII", data, 2)
    end = start + 18 * count
    require(start >= 20 + 40 * sections and count >= 3 and end + 4 <= len(data)
            and struct.unpack_from("<I", data, end)[0] == len(data) - end,
            "invalid Rust COFF symbol table")
    # Only a symbol boundary can introduce the final .file and its two auxiliary records.
    index = 0
    while index < count - 3:
        index += 1 + data[start + 18 * index + 17]
    source = (unit[1] or unit[2]).encode()
    file_symbol = struct.pack("<8sIhHBB36s", b".file", 0, -2, 0, 103, 2, source)
    require(index == count - 3 and len(source) <= 36 and data[end-54:end] == file_symbol,
            "wrong Rust codegen unit")


def encoded_size(size: int) -> bytes:
    """Rust uses unsigned LEB128 for the count and each string length."""
    if size < 128:
        return bytes([size])
    return bytes([128 | (size & 127)]) + encoded_size(size >> 7)


def check_rust_members(archive: Path, rust: dict[str, bytes]) -> None:
    """Require the current Cargo metadata and exactly the codegen units rustc indexed."""
    require("lib.rmeta" in rust and "lib.rmeta-link" in rust, "missing Rust metadata")
    sibling = archive.with_suffix(".rmeta")
    metadata = metadata_section(rust["lib.rmeta"], link=False)
    require(sibling.is_file() and metadata.startswith(b"rust\0\0\0\n")
            and metadata == sibling.read_bytes(), "Rust metadata does not match the Cargo artifact")
    crate = archive.stem.removeprefix("lib")
    units = [name for name in rust if name.endswith(".rcgu.o")]
    require(units and re.fullmatch("ito_lt_sys-[0-9a-f]{16}", crate), "missing Rust codegen units")
    for name in units:
        check_unit(name, rust[name], crate)
    link = metadata_section(rust["lib.rmeta-link"], link=True)
    index = encoded_size(len(units)) + b"".join(
        encoded_size(len(name)) + name.encode() + b"\xc1" for name in units
    )
    # A count and one empty entry per native library follow the unit list.
    tail = link[len(index):]
    require(link.startswith(index) and tail and tail[0] < 128
            and tail[1:] == bytes(tail[0]) + b"rust-end-file", "Rust metadata index mismatch")


def imports(lines: Iterable[str]) -> str:
    """Ignore definitions from the archive. Preserve every constructor overload used by Ito."""
    names = []
    abi = 0
    record = re.compile(r"^\s*[0-9a-fA-F]+\s+[0-9a-fA-F]+\s+(UNDEF|SECT\w+)\s+"
                        r"notype\s+\(\)\s+External\s+\|\s+(\S+)(?:\s+\((.+)\))?\s*$")
    for line in lines:
        match = record.match(line)
        if not match:
            continue
        section, decorated, readable = match.groups()
        if section != "UNDEF":
            abi += decorated == "ito_lt_abi_version"
        elif decorated.startswith(("??0session@", "??0session_params@", "?create_smart_ban_plugin@",
                                   "?read_session_params@", "?create_ut_pex_plugin@")):
            require(readable and "libtorrent::" in readable, "unknown MSVC session import")
            names.append(readable)
    require(abi == 1, "expected one static bridge definition")
    return "\n".join(names)


def bridge_imports(archive: Path) -> str:
    # Stream large symbol tables. Reading the whole archive dump can exceed a
    # gigabyte in builds with embedded debug information.
    with subprocess.Popen(["dumpbin.exe", "/nologo", "/symbols", str(archive)],
                          stdout=subprocess.PIPE, text=True,
                          env={**os.environ, "VSLANG": "1033"}) as process:
        result = imports(process.stdout)
        require(process.wait() == 0, "cannot inspect COFF symbol table")
        return result
