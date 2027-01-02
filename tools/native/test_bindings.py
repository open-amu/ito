"""A successful command cannot compensate for an empty or partial foreign interface."""

from pathlib import Path
import tempfile
import unittest

from bindings import verify_sources, METHODS


class BindingTests(unittest.TestCase):
    def test_each_generated_language_must_contain_the_managed_methods(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            swift = root / "ito_profile.swift"
            kotlin = root / "uniffi/ito_profile/ito_profile.kt"
            kotlin.parent.mkdir(parents=True)
            for bad, other in ((swift, kotlin), (kotlin, swift)):
                def write(path, names):
                    token = "func" if path == swift else "fun"
                    path.write_text("\n".join(f"{token} `{name}`(" for name in names))
                write(other, METHODS)
                for index in range(len(METHODS)):
                    write(bad, [name for i, name in enumerate(METHODS) if i != index])
                    with self.assertRaises(ValueError):
                        verify_sources(root)
            swift.write_text("\n".join(f"func {name}(" for name in METHODS))
            kotlin.write_text("\n".join(f"fun `{name}`(" for name in METHODS))
            self.assertEqual((swift, kotlin), verify_sources(root))
