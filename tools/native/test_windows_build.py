"""Check the Windows host boundary with synthetic tool and dependency replies."""

import os
from pathlib import Path
import sys
import unittest
from unittest.mock import patch

from sources import BRIDGE, ROOT
from windows_build import HOST, check_includes, configure


class WindowsBuildTests(unittest.TestCase):
    def setUp(self):
        changes = patch.dict(os.environ, {"LIB": "sdk", "INCLUDE": "sdk"}, clear=True)
        changes.start()
        self.addCleanup(changes.stop)

    @patch("windows_build.shutil.which", return_value="found")
    def test_only_the_native_x64_developer_toolchain_can_build(self, _which):
        for host, sanitizer in [("aarch64-pc-windows-msvc", ""),
                                ("x86_64-pc-windows-gnu", ""), (HOST, "undefined")]:
            with self.assertRaises(ValueError):
                configure(host, sanitizer)
        for name in ("INCLUDE", "LIB"):
            with patch.dict(os.environ, {name: ""}), self.assertRaises(ValueError):
                configure(HOST, "")
        with patch.dict(os.environ, PYTHON3="python3"), self.assertRaises(ValueError):
            configure(HOST, "")

    def test_a_missing_tool_or_sanitizer_runtime_blocks_the_build(self):
        for missing in ("dumpbin.exe", "lib.exe", "cl.exe", "ninja.exe", "link.exe",
                        "clang_rt.asan_dynamic-x86_64.dll"):
            def lookup(name, **_):
                return None if name == missing else "present"
            with self.subTest(missing=missing), patch("windows_build.shutil.which", lookup):
                with self.assertRaises(ValueError):
                    configure(HOST, "address")

    @patch("windows_build.shutil.which", return_value="found")
    def test_only_the_active_flags_receive_the_map_option(self, _which):
        os.environ.update(CL="/MT", LINK="/LIBPATH:other", RUSTFLAGS="plain",
                          CARGO_ENCODED_RUSTFLAGS="encoded")
        configure(HOST, "address")
        self.assertEqual(os.environ["CARGO_ENCODED_RUSTFLAGS"], "encoded\x1f-Clink-arg=/MAP")
        self.assertEqual(os.environ["RUSTFLAGS"], "plain")
        self.assertEqual(os.environ["PYTHON3"], sys.executable)
        self.assertNotIn("CL", os.environ)
        self.assertNotIn("LINK", os.environ)

    def test_the_symbol_reader_and_librarian_must_match_the_compiler_toolset(self):
        for other in ("link.exe", "lib.exe", "dumpbin.exe"):
            def locate(name):
                return ("old/" if name == other else "current/") + name
            with self.subTest(other=other), patch("windows_build.shutil.which", locate):
                with self.assertRaisesRegex(ValueError, "toolset"):
                    configure(HOST, "")

    @patch("windows_build.subprocess.check_output")
    def test_missing_header_dependencies_cannot_pass_after_a_successful_build(self, inspect):
        record = "CMakeFiles/ito_lt.dir/cpp/abi.cpp.obj: #deps 2, deps mtime 42 (VALID)"
        header = ROOT / BRIDGE / "include/ito_lt.h"
        slots = ROOT / "limits/bt_session_slots.inc"
        inspect.return_value = f"{record}\n    {header}\n    {slots}\n"
        check_includes(Path.cwd())
        for invalid in ["", record, record + "\n    wrong.h", record.replace("VALID", "STALE"),
                        f"{record}\n    {header}\n", f"{record}\n    {slots}\n"]:
            inspect.return_value = invalid
            with self.assertRaises(ValueError):
                check_includes(Path.cwd())
