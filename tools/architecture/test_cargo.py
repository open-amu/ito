"""Exercise the architecture gate with real Cargo declarations in isolated workspaces."""

import subprocess
import sys
import tempfile
import unittest
from pathlib import Path


CHECKER = Path(__file__).with_name("check_arch.py")
INACTIVE = "unix" if sys.platform == "win32" else "windows"


def write_crate(root, name, declarations):
    crate = root / name
    (crate / "src").mkdir(parents=True)
    (crate / "src" / "lib.rs").touch()
    (crate / "Cargo.toml").write_text(
        f'[package]\nname = "{name}"\nversion = "0.1.0"\nedition = "2024"\n'
        f"\n{declarations}\n",
        encoding="utf-8",
    )


def check_workspace(*, domain="", engine=""):
    # Each fixture has only one directed edge. Cargo must succeed even for a
    # forbidden edge, so a cycle or a malformed manifest cannot satisfy the test.
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        manifest = root / "Cargo.toml"
        manifest.write_text(
            '[workspace]\nresolver = "3"\nmembers = ["ito-domain", "ito-engine"]\n'
            '\n[workspace.dependencies]\n'
            'model = { package = "ito-domain", path = "ito-domain" }\n',
            encoding="utf-8",
        )
        write_crate(root, "ito-domain", domain)
        write_crate(root, "ito-engine", engine)
        metadata = root / "metadata.json"
        with metadata.open("wb") as output:
            subprocess.run(
                ["cargo", "metadata", "--offline", "--no-deps", "--format-version", "1",
                 "--manifest-path", manifest],
                check=True,
                stdout=output,
            )
        return subprocess.run(
            [sys.executable, "-B", CHECKER, "--metadata", metadata],
            capture_output=True,
            encoding="utf-8",
        )


class CargoArchitectureTests(unittest.TestCase):
    def test_allowed_subset_with_inherited_alias(self):
        result = check_workspace(engine="[dependencies]\nmodel.workspace = true")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("workspace (2 members, 1 internal declarations)", result.stdout)

    def test_reverse_dependencies(self):
        direct = 'ito-engine = { path = "../ito-engine" }'
        alias = 'planner = { package = "ito-engine", path = "../ito-engine" }'
        declarations = {
            "direct": f"[dependencies]\n{direct}",
            "renamed": f"[dependencies]\n{alias}",
            "optional": '[dependencies]\nito-engine = { path = "../ito-engine", optional = true }',
            "inactive": f"[target.'cfg({INACTIVE})'.dependencies]\n{direct}",
            "development": f"[dev-dependencies]\n{direct}",
            "build": f"[build-dependencies]\n{direct}",
            "combined": f"[target.'cfg({INACTIVE})'.dev-dependencies]\n{alias}",
        }
        for case, declaration in declarations.items():
            with self.subTest(case=case):
                result = check_workspace(domain=declaration)
                self.assertEqual(result.returncode, 1, result.stdout)
                self.assertIn("ito-domain -> ito-engine: forbidden dependency", result.stderr)


if __name__ == "__main__":
    unittest.main(verbosity=2)
