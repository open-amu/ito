"""Exercise the architecture gate with real Cargo declarations in isolated workspaces."""

import os
import subprocess
import sys
import tempfile
import unittest
from contextlib import contextmanager
from pathlib import Path


CHECKER = Path(__file__).with_name("check_arch.py")
INACTIVE = "unix" if sys.platform == "win32" else "windows"
HELPER_PATCH = '[patch.crates-io]\nhelper = { path = "tests/helper" }'


def write_crate(root, name, declarations, source=""):
    crate = root / name
    (crate / "src").mkdir(parents=True)
    (crate / "src" / "lib.rs").write_text(source, encoding="utf-8")
    (crate / "Cargo.toml").write_text(
        f'[package]\nname = "{name}"\nversion = "0.1.0"\nedition = "2024"\n'
        f"\n{declarations}\n",
        encoding="utf-8",
    )


def vendor_registry_helper(root, dependencies=""):
    # A directory source preserves the registry package's identity offline.
    vendor = root / "vendor"
    write_crate(vendor, "helper", dependencies)
    (vendor / "helper/.cargo-checksum.json").write_text(
        '{"files":{},"package":null}', encoding="utf-8")
    home = root / "cargo-home"
    home.mkdir()
    (home / "config.toml").write_text(
        '[source.crates-io]\nreplace-with = "vendored"\n'
        f'[source.vendored]\ndirectory = "{vendor.as_posix()}"\n',
        encoding="utf-8",
    )


@contextmanager
def workspace(*, domain="", engine="", patch=""):
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        (root / "Cargo.toml").write_text(
            '[workspace]\nresolver = "3"\nmembers = ["ito-domain", "ito-engine"]\n'
            'exclude = ["tests"]\n'
            '\n[workspace.dependencies]\n'
            'model = { package = "ito-domain", path = "ito-domain" }\n'
            f'\n{patch}\n',
            encoding="utf-8",
        )
        write_crate(root, "ito-domain", domain)
        write_crate(root, "ito-engine", engine)
        yield root


def cargo(root, *args):
    return subprocess.run(
        ["cargo", *args, "--offline", "--quiet", "--manifest-path", root / "Cargo.toml"],
        env=dict(os.environ, CARGO_HOME=str(root / "cargo-home"),
                 CARGO_TARGET_DIR=str(root / "target")),
        check=True,
        stdout=subprocess.PIPE,
        encoding="utf-8",
    ).stdout


def check_workspace(root, mode="--all-features"):
    # Cargo must succeed even for a forbidden edge. A cycle or an invalid
    # manifest must never count as a rejection by the architecture checker.
    metadata = root / "metadata.json"
    metadata.write_text(cargo(root, "metadata", "--format-version", "1", mode), encoding="utf-8")
    return subprocess.run(
        [sys.executable, "-B", CHECKER, "--metadata", metadata],
        capture_output=True,
        encoding="utf-8",
    )


class CargoArchitectureTests(unittest.TestCase):
    def assert_rejected(self, result, diagnostic):
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertIn(diagnostic, result.stderr)

    def test_allowed_subset_with_inherited_alias(self):
        with workspace(engine='[dependencies]\nmodel.workspace = true\nhelper = "0.1"') as root:
            vendor_registry_helper(root)
            result = check_workspace(root)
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
            with self.subTest(case=case), workspace(domain=declaration) as root:
                self.assert_rejected(check_workspace(root), "ito-domain -> ito-engine: forbidden dependency")

    def test_nonmember_cannot_bridge_a_dev_dependency_back_to_engine(self):
        # A dev edge lets this cycle compile. Domain's tests can actually call
        # engine code through the excluded helper, even with a registry patch.
        for dep, patch in [
            ('{ path = "../tests/helper" }', ""),
            ('"=0.1.0"', HELPER_PATCH),
        ]:
            with self.subTest(dep=dep), workspace(
                domain=f"[dev-dependencies]\nhelper = {dep}",
                engine="[dependencies]\nmodel.workspace = true",
                patch=patch,
            ) as root:
                write_crate(root / "tests", "helper",
                            '[dependencies]\nito-engine = { path = "../../ito-engine" }',
                            'pub use ito_engine::example;')
                (root / "ito-engine/src/lib.rs").write_text("pub fn example() {}", encoding="utf-8")
                (root / "ito-domain/src/lib.rs").write_text(
                    "#[test] fn reverse_edge() { helper::example(); }", encoding="utf-8")
                cargo(root, "check", "--tests")
                self.assert_rejected(check_workspace(root), "local dependency outside workspace")

    def test_optional_registry_dependency_patched_to_a_local_package(self):
        declaration = '[dependencies]\nhelper = { version = "0.1", optional = true }'
        with workspace(domain=declaration, patch=HELPER_PATCH) as root:
            write_crate(root / "tests", "helper", "")
            self.assert_rejected(check_workspace(root), "local dependency outside workspace")
            self.assert_rejected(check_workspace(root, "--no-default-features"), "--all-features")

    def test_registry_helper_cannot_depend_on_a_patched_workspace_member(self):
        with workspace(
            domain='[dev-dependencies]\nhelper = "0.1"',
            engine="[dependencies]\nmodel.workspace = true",
            patch='[patch.crates-io]\nito-engine = { path = "ito-engine" }',
        ) as root:
            vendor_registry_helper(root, '[dependencies]\nito-engine = "0.1"')
            cargo(root, "check", "--tests")
            self.assert_rejected(check_workspace(root), "helper -> ito-engine: external package")

    def test_no_deps_omits_patch_resolution(self):
        with workspace() as root:
            self.assert_rejected(check_workspace(root, "--no-deps"), "--no-deps")


if __name__ == "__main__":
    unittest.main(verbosity=2)
