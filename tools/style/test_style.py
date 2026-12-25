"""Exercise both workspaces in temporary trees without weakening the repository checks."""

import io
import os
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from check_ignored import ignored_tests
from check_style import check_style


class StyleTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)

    def write(self, name, text):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(text.encode("utf-8"))

    def check(self, expected):
        diagnostics = io.StringIO()
        passed = check_style(self.root, diagnostics)
        output = diagnostics.getvalue()
        self.assertEqual(passed, expected, output)
        return output

    def test_inner_docs_must_start_the_file_and_include_text(self):
        for text in (
            "",
            "use super::*;\n",
            "/// Outer docs.\n",
            "// Ordinary comment.\n",
            "\n//! Too late.\n",
            "//!   \n//!\nfn run() {}\n",
        ):
            with self.subTest(text=text):
                self.write("crates/app/src/lib.rs", text)
                self.assertIn("M1", self.check(False))

        self.write("crates/app/src/lib.rs", "//!\n//! A documented constraint.\n")
        self.check(True)

    def test_independent_tests_and_unit_tests_still_require_docs_and_named_modules(self):
        self.write("tests/contracts/mod.rs", "use self::client;\n")
        self.write("crates/app/src/claim/tests.rs", "use super::*;\n")
        self.write("adapters/db/tests/mod.rs", "//! Keep all writes atomic.\n")
        output = self.check(False)
        self.assertEqual(output.count("M1"), 2)
        self.assertEqual(output.count("M2"), 2)
        self.assertIn(str(Path("adapters/db/tests/mod.rs")), output)
        self.assertIn(str(Path("tests/contracts/mod.rs")), output)
        self.assertIn(str(Path("crates/app/src/claim/tests.rs")), output)

    def test_a_named_module_and_its_submodules_pass(self):
        self.write("crates/app/src/claim.rs", "//! Only one owner can write.\n")
        self.write("crates/app/src/claim/verify.rs", "//! Reject stale owners.\n")
        self.check(True)

    def test_only_test_paths_are_exempt_from_the_size_guideline(self):
        text = "//! Keep test state isolated.\n" + "//\n" * 300
        for name in (
            "tests/src/bin/fixture.rs",
            "tests/faults/restart.rs",
            "bench/load.rs",
            "crates/app/src/claim/tests.rs",
            "crates/app/src/claim/tests/conflicts.rs",
            "adapters/db/tests/commit.rs",
        ):
            self.write(name, text)
        self.assertNotIn("M3", self.check(True))
        self.write("crates/app/src/contests.rs", text)
        self.assertIn("M3", self.check(True))

    def test_size_thresholds_count_physical_lines_with_or_without_a_final_newline(self):
        for lines, diagnostic in ((200, None), (201, "WARN"), (300, "WARN"), (301, "REVIEW")):
            for ending in ("", "\r\n"):
                with self.subTest(lines=lines, ending=ending):
                    text = "//! Keep a single writer.\r\n" + "//\r\n" * (lines - 2) + "//"
                    self.write("native/bridge/build.rs", text + ending)
                    output = self.check(True)
                    if diagnostic:
                        self.assertIn(f"{diagnostic} M3", output)
                        self.assertIn(f"{lines} lines", output)
                    else:
                        self.assertNotIn("M3", output)

    def test_generated_and_third_party_sources_are_out_of_scope(self):
        self.write("drivers/driver/src/lib.rs", "//! Keep one driver per session.\n")
        for name in (
            "target/debug/build/generated.rs",
            "tests/target/debug/build/generated.rs",
            "native/bridge/vendor/src/mod.rs",
            "adapters/db/third_party/src/mod.rs",
            "third-party/package/src/mod.rs",
            "docs/example.rs",
        ):
            self.write(name, "")
        self.check(True)

    def test_linked_sources_and_module_directories_cannot_hide_checks(self):
        self.write("crates/app/src/lib.rs", "//! Only one writer can claim the output.\n")
        self.write("tests/contracts/claim.rs", "//! Verify ownership before dispatch.\n")
        self.write("target/generated/mod.rs", "")
        source = self.root / "crates/app/src/linked.rs"
        modules = self.root / "tests/contracts/linked"
        if os.name == "nt":
            # Ordinary Windows hosts cannot assume symlink privileges. Feed
            # the scanner both link classifications without creating links.
            source.touch()
            modules.mkdir()
            with patch.object(Path, "is_symlink", lambda path: path in (source, modules)):
                output = self.check(False)
        else:
            source.symlink_to("lib.rs")
            modules.symlink_to(self.root / "target/generated", target_is_directory=True)
            output = self.check(False)
        self.assertIn(str(Path("crates/app/src/linked.rs")), output)
        self.assertIn(str(Path("tests/contracts/linked")), output)
        self.assertEqual(output.count("cannot verify a symlink"), 2)
        self.assertNotIn("mod.rs", output)

    def test_an_empty_scan_cannot_pass(self):
        self.assertIn("no Rust sources", self.check(False))

    def test_merge_guard_uses_the_pinned_toolchain_from_any_caller_directory(self):
        root = Path(__file__).resolve().parents[2]
        for manifest in (root / "Cargo.toml", root / "tests/Cargo.toml"):
            with self.subTest(manifest=manifest), patch("check_ignored.subprocess.run") as run:
                run.return_value.stdout = ""
                self.assertEqual(ignored_tests(manifest), [])
                self.assertEqual(run.call_args.kwargs.get("cwd"), root)

    def test_merge_guard_reports_ignored_cases_without_executing_them(self):
        self.write("Cargo.toml", '[package]\nname="merge_guard"\nversion="0.1.0"\nedition="2024"\n')
        self.write("Cargo.lock", 'version = 4\n[[package]]\nname="merge_guard"\nversion="0.1.0"\n')
        self.write("src/lib.rs", """
            //! The text #[ignore] here is not a test attribute.
            #[test] fn active() { panic!() }
            #[test] #[ignore = "repro"] fn reproducer() { panic!() }
            #[cfg_attr(test, ignore)] #[test] fn conditional() { panic!() }
        """)
        self.assertEqual(ignored_tests(self.root / "Cargo.toml"),
                         ["conditional: test", "reproducer: test"])


if __name__ == "__main__":
    unittest.main(verbosity=2)
