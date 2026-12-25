"""Check the bridge object lineage without a compiler, submodules or archive tools."""

import shlex
import struct
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from provenance import audit, bridge_bundle, check_members
from sources import BRIDGE, ROOT


class ArchiveTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.build = Path(directory.name).resolve() / "native build"
        (self.build / "lib").mkdir(parents=True)
        self.archive = self.build / "lib/libtorrent-rasterbar.a"
        self.bridge = self.build / "lib/libito_lt.a"
        self.bundle = self.build / "libito_lt_sys.rlib"
        self.cargo = {
            "reason": "compiler-artifact",
            "target": {"kind": ["lib"], "name": "ito_lt_sys"},
            "features": ["native"],
            "filenames": [str(self.bundle), "other.rmeta"],
        }
        self.commands = []
        self.upstream = self.compile("vendor/libtorrent/src/session.cpp", b"library")
        self.wrapper = self.compile("cpp/session.cpp", b"session wrapper")
        self.pack(self.archive, [self.upstream])
        self.pack(self.bridge, [self.wrapper])
        self.pack(self.bundle, [self.wrapper, self.upstream])

    def compile(self, relative, content):
        output = Path(relative + ".o")
        path = self.build / output
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(content)
        self.commands.append({
            "file": str(ROOT / BRIDGE / relative), "directory": str(self.build),
            "command": shlex.join(["c++", "-c", relative, "-o", str(output)]),
        })
        return path

    @staticmethod
    def member(name, data):
        header = name.ljust(16) + b" " * 32 + str(len(data)).encode().ljust(10) + b"`\n"
        return header + data + b"\n" * (len(data) % 2)

    def pack(self, archive, objects):
        buf = bytearray(b"!<arch>\n")
        buf += self.member(b"/", b"symbols")
        if archive == self.bundle:
            buf += self.member(b"lib.rmeta/", b"metadata")
            buf += self.member(b"//", b"ito_lt_sys-test.rcgu.o/\n")
            buf += self.member(b"/0", b"rust")
        for path in objects:
            name = path.name.encode() + b"\0"
            buf += self.member(b"#1/" + str(len(name)).encode(), name + path.read_bytes())
        archive.write_bytes(buf)

    def test_truncated_members_and_indirect_object_storage_are_rejected(self):
        for content in (b"!<thin>\n", b"!<arch>\npartial",
                        b"!<arch>\n" + self.member(b"short.o/", b"missing")[:-3],
                        b"!<arch>\n" + self.member(b"#1/12", b"tiny"),
                        b"!<arch>\n" + self.member(b"/5", b"missing name")):
            self.bridge.write_bytes(content)
            with self.subTest(content=content), self.assertRaises(ValueError):
                check_members(self.bridge, [self.wrapper])

    def test_each_rust_target_must_resolve_to_one_native_bundle(self):
        self.assertEqual(bridge_bundle([self.cargo]), self.bundle)
        for messages in ([], [self.cargo, self.cargo], [dict(self.cargo, features=[])],
                         [dict(self.cargo, filenames=[])],
                         [dict(self.cargo, filenames=["first.rlib", "other.rlib"])]):
            with self.subTest(messages=messages), self.assertRaises(ValueError):
                bridge_bundle(messages)

    def test_both_session_objects_are_checked_even_when_their_names_collide(self):
        audit(self.build, self.commands, [self.cargo])
        self.pack(self.bundle, [self.upstream, self.wrapper])
        audit(self.build, self.commands, [self.cargo])
        for duplicate in (self.upstream, self.wrapper):
            self.pack(self.bundle, [duplicate, duplicate])
            with self.subTest(duplicate=duplicate), self.assertRaisesRegex(ValueError, "wrong object"):
                audit(self.build, self.commands, [self.cargo])

    def test_compiling_one_implementation_twice_is_rejected_even_if_only_one_is_archived(self):
        with self.assertRaisesRegex(ValueError, "duplicate native compilation"):
            audit(self.build, [*self.commands, self.commands[0]], [self.cargo])

    def test_missing_extra_or_replaced_objects_cannot_pass_under_the_same_archive_name(self):
        for archive in (self.archive, self.bridge, self.bundle):
            contents = archive.read_bytes()
            archive.write_bytes(contents.replace(b"library", b"altered").replace(b"wrapper", b"changed"))
            with self.subTest(archive=archive), self.assertRaisesRegex(ValueError, "wrong object"):
                audit(self.build, self.commands, [self.cargo])
            archive.write_bytes(contents)
            archive.write_bytes(contents + self.member(b"second.cpp.o/", b"other"))
            with self.assertRaisesRegex(ValueError, "duplicate native objects"):
                audit(self.build, self.commands, [self.cargo])
            archive.write_bytes(contents)
        self.pack(self.bundle, [self.upstream])
        with self.assertRaisesRegex(ValueError, "missing"):
            check_members(self.bundle, [self.upstream, self.wrapper])

    def test_rust_archive_cannot_conceal_a_foreign_object_behind_a_different_suffix(self):
        for name in ("foreign.o", "second.cc.o", "other.cxx.o"):
            foreign = self.build / name
            foreign.write_bytes(b"additional implementation")
            self.pack(self.bundle, [self.wrapper, self.upstream, foreign])
            with self.subTest(name=name), self.assertRaises(ValueError):
                audit(self.build, self.commands, [self.cargo])

    def test_embedding_the_real_object_in_a_different_payload_is_not_a_match(self):
        copy = self.build / self.wrapper.name
        copy.write_bytes(self.wrapper.read_bytes() + b"trailing bytes")
        self.pack(self.bundle, [copy, self.upstream])
        with self.assertRaises(ValueError):
            audit(self.build, self.commands, [self.cargo])

    def pack_coff(self, archive, objects):
        # Both linker members and the NUL-terminated long-name table are present.
        data = self.member(b"/", b"first") + self.member(b"/", b"second")
        strings = bytearray()
        entries = []
        for name, payload in objects:
            entries.append(self.member(f"/{len(strings)}".encode(), payload))
            strings += name.encode() + b"\0"
        data += self.member(b"//", strings) + b"".join(entries)
        archive.write_bytes(b"!<arch>\n" + data)
        return [name for name, _ in objects]

    @staticmethod
    def coff_object(section, payload, unit=None):
        strings = b""
        if len(section) > 8:
            strings = section + b"\0"
            section = b"/4"
        symbols = struct.pack("<8sIhHBB", b"@feat.00", 0, -1, 0, 3, 0)
        if unit:
            symbols += struct.pack("<8sIhHBB36s", b".file", 0, -2, 0, 103, 2, unit)
        header = struct.pack("<HHIIIHH", 0x8664, 1, 0, 60 + len(payload), len(symbols) // 18, 0, 0)
        flags = 0x60300020 if section == b".text" else 0x100800
        section = struct.pack("<8sIIIIIIHHI", section, 0, 0, len(payload), 60, 0, 0, 0, 0, flags)
        return header + section + payload + symbols + struct.pack("<I", len(strings) + 4) + strings

    def rust_members(self, incremental=False):
        self.bundle = self.build / "libito_lt_sys-0123456789abcdef.rlib"
        metadata = self.bundle.with_suffix(".rmeta")
        self.cargo["filenames"] = [str(self.bundle), str(metadata)]
        metadata.write_bytes(b"rust\0\0\0\n" + bytes(8) + b"test metadata")
        unit = "1ehk8iv6u58e9we7fqt6z7biq" if incremental else "ito_lt_sys.e1cf549e911cf16f-cgu.0"
        suffix = ".1455h31" if incremental else ""
        name = f"{self.bundle.stem[3:]}.{unit}{suffix}.rcgu.o"
        link = bytes([1, len(name)]) + name.encode() + b"\xc1\x08" + bytes(8) + b"rust-end-file"
        return [("lib.rmeta", self.coff_object(b".rmeta", metadata.read_bytes())),
                ("lib.rmeta-link", self.coff_object(b".rmeta-link", link)),
                (name, self.coff_object(b".text", b"rust", unit.encode()))]

    def test_windows_rlib_accepts_only_this_builds_metadata_and_rust_units(self):
        abi = self.build / "abi.cpp.obj"
        abi.write_bytes(self.coff_object(b".text", b"native"))

        def inspect(rust):
            listing = self.pack_coff(self.bundle, [*rust, (abi.name, abi.read_bytes())])
            with patch("coff.inspect", return_value="\n".join(listing)):
                check_members(self.bundle, [abi], windows_root=self.build)

        inspect(self.rust_members(incremental=True))
        rust = self.rust_members()
        inspect(rust)
        for name in ("lib.rmeta", "lib.rmeta-link", "ito_lt_sys-foreign.rcgu.o", rust[2][0]):
            with self.subTest(extra=name), self.assertRaises(ValueError):
                inspect([*rust, (name, abi.read_bytes())])
        for i, (name, _) in enumerate(rust):
            with self.subTest(replaced=name), self.assertRaises(ValueError):
                inspect([*rust[:i], (name, abi.read_bytes()), *rust[i + 1:]])
            with self.subTest(missing=name), self.assertRaises(ValueError):
                inspect([*rust[:i], *rust[i + 1:]])
        for i, (name, data) in enumerate(rust):
            with self.subTest(mismatched=name), self.assertRaises(ValueError):
                altered = data.replace(b"test metadata", b"old  metadata").replace(b"cgu.0", b"cgu.1")
                inspect([*rust[:i], (name, altered), *rust[i + 1:]])

    def test_coff_members_keep_their_full_names_and_bytes_across_lib_and_rlib(self):
        ms = [self.build / "lib" / name for name in ("torrent-rasterbar.lib", "ito_lt.lib")]
        names = [r"vendor\src\session.cpp.obj", r"cpp\session.cpp.obj"]
        payload = [b"\x64\x86\x01" + bytes(17) + data for data in (b"upstream", b"bridge")]
        listings = {}
        rust = self.rust_members()

        def pack(archive, indices):
            entries = rust.copy() if archive == self.bundle else []
            entries.extend((names[index], payload[index]) for index in indices)
            listings[archive] = self.pack_coff(archive, entries)

        for i, archive in enumerate(ms):
            obj = self.build / names[i].replace("\\", "/")
            obj.parent.mkdir(exist_ok=True, parents=True)
            obj.write_bytes(payload[i])
            entry = self.commands[i]
            source = entry["file"].replace("/", "\\")
            entry["command"] = f'cl.exe /Fo"{names[i]}" /c "{source}"'
            pack(archive, [i])
        pack(self.bundle, [0, 1])

        def report(tool, option, archive):
            self.assertEqual((tool, option), ("lib.exe", "/list"))
            return "\n".join(reversed(listings[archive]))

        with patch("coff.inspect", side_effect=report):
            audit(self.build, self.commands, [self.cargo], windows=True)
            listings[self.bundle].append(names[1])
            with self.assertRaisesRegex(ValueError, "librarian"):
                audit(self.build, self.commands, [self.cargo], windows=True)
            pack(self.bundle, [1, 1])
            with self.assertRaisesRegex(ValueError, "duplicate native objects"):
                audit(self.build, self.commands, [self.cargo], windows=True)
            pack(self.bundle, [0, 1])
            self.bundle.write_bytes(self.bundle.read_bytes().replace(b"bridge", b"second"))
            with self.assertRaisesRegex(ValueError, "wrong object"):
                audit(self.build, self.commands, [self.cargo], windows=True)

    def test_x64_bigobj_is_accepted_but_a_dll_import_record_or_x86_is_rejected(self):
        from coff import check_object

        big = (b"\0\0\xff\xff\x02\0\x64\x86" + bytes(4)
               + bytes.fromhex("c7a1bad1eebaa94baf20faf66aa4dcb8") + bytes(28))
        check_object(big)
        for value in (big[:12], b"\x4c\x01" + bytes(48),
                      b"\0\0\xff\xff\0\0\x64\x86" + bytes(48), big[:12] + bytes(44)):
            with self.subTest(header=value[:12]), self.assertRaises(ValueError):
                check_object(value)
