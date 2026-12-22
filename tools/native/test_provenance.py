"""Check the bridge object lineage without a compiler, submodules or archive tools."""

import shlex
import tempfile
import unittest
from pathlib import Path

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
