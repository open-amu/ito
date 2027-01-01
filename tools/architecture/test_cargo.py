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


def vendor_registry(root, packages):
    # A directory source preserves the registry package's identity offline.
    vendor = root / "vendor"
    for name, dependencies in packages.items():
        write_crate(vendor, name, dependencies)
        (vendor / name / ".cargo-checksum.json").write_text(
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


def cargo(root, *args, offline=True):
    return subprocess.run(
        ["cargo", *args, "--quiet", "--manifest-path", root / "Cargo.toml"],
        env=dict(os.environ, CARGO_HOME=str(root / "cargo-home"),
                 CARGO_NET_OFFLINE=str(offline).lower(),
                 CARGO_TARGET_DIR=str(root / "target")),
        check=True,
        stdout=subprocess.PIPE,
        encoding="utf-8",
    ).stdout


def git_helper(root, package):
    repo = root / "upstream"
    write_crate(repo, package, "", "pub fn example() -> u8 { 42 }")
    write_crate(repo, "helper",
                f'[dependencies]\nbackend = {{ package = "{package}", path = "../{package}" }}',
                "pub use backend::example;")
    # Ignore hooks, signing and index settings inherited from a developer's checkout.
    env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
    env.update(GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1")
    for args in [
        ["init", "-q"],
        ["add", "--", "helper", package],
        ["-c", "user.name=Fixture", "-c", "user.email=test@example.invalid",
         "commit", "-qm", "Add fixture packages"],
    ]:
        subprocess.run(["git", *args], cwd=repo, env=env, check=True)
    with (root / "ito-domain/Cargo.toml").open("a", encoding="utf-8") as manifest:
        manifest.write(f'[dev-dependencies]\nhelper = {{ git = "{repo.as_uri()}" }}\n')
    # Cargo refuses even file:// for an uncached Git checkout in offline mode.
    # This fixture only has the local repository and path dependencies.
    cargo(root, "fetch", offline=False)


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
            vendor_registry(root, {"helper": ""})
            result = check_workspace(root)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("workspace (2 members, 1 internal declarations)", result.stdout)

    def test_only_the_managed_profile_may_sample_local_interfaces(self):
        for peer in ("ito-profile", "ito-runtime", "ito-domain", "ito-engine", "ito-sqlite", "ito-libtorrent"):
            self.check_edge(peer, "ito-network-sys", allowed=peer == "ito-profile")
            self.check_edge("ito-network-sys", peer, allowed=False)

    def test_only_the_lock_and_root_owners_can_observe_the_volume(self):
        for peer in ("ito-fs", "ito-sqlite", "ito-runtime", "ito-domain", "ito-libtorrent"):
            self.check_edge(peer, "ito-volume-sys", allowed=peer in {"ito-fs", "ito-sqlite"})
            self.check_edge("ito-volume-sys", peer, allowed=False)

    def test_process_identity_is_private_to_the_lifetime_lock_owner(self):
        for peer in ("ito-sqlite", "ito-fs", "ito-runtime", "ito-libtorrent", "ito-volume-sys"):
            self.check_edge(peer, "ito-process-sys", allowed=peer == "ito-sqlite")
            self.check_edge("ito-process-sys", peer, allowed=False)

    def test_only_filesystem_and_sqlite_adapters_may_use_the_windows_file_bridge(self):
        for adapter in ["ito-fs", "ito-sqlite"]:
            self.check_edge(adapter, "ito-winfs-sys", allowed=True)
        for peer in [
            "ito-runtime", "ito-engine", "ito-volume-sys", "ito-lt-sys",
            "ito-libtorrent", "ito-aria2", "ito-gopeed",
        ]:
            self.check_edge(peer, "ito-winfs-sys", allowed=False)
            self.check_edge("ito-winfs-sys", peer, allowed=False)

    def test_runtime_cannot_depend_on_the_managed_profile_even_in_tests(self):
        for kind in ("dependencies", "dev-dependencies"):
            self.check_edge("ito-runtime", "ito-profile", kind=kind, allowed=False)

    def test_profile_assembles_sessions_without_direct_access_to_native_bridges(self):
        for dependency in (
            "ito-domain", "ito-ports", "ito-engine", "ito-runtime", "ito-sqlite",
            "ito-fs", "ito-tracker", "ito-credentials", "ito-libtorrent",
        ):
            self.check_edge("ito-profile", dependency, allowed=True)
        for bridge in ("ito-lt-sys", "ito-volume-sys", "ito-process-sys", "ito-winfs-sys", "ito-wintrust-sys"):
            self.check_edge("ito-profile", bridge, allowed=False)

    def test_daemon_and_ffi_delegate_session_assembly_to_the_profile(self):
        for host in ("itod", "ito-ffi"):
            self.check_edge(host, "ito-profile", allowed=True)
            for target in ("ito-runtime", "ito-credentials", "ito-tracker", "ito-sqlite",
                           "ito-fs", "ito-libtorrent", "ito-aria2", "ito-gopeed"):
                self.check_edge(host, target, allowed=False)

    def test_only_the_profile_uses_the_binding_adapter_and_ffi_only_reexports_it(self):
        self.check_edge("ito-profile", "ito-uniffi", allowed=True)
        self.check_edge("ito-uniffi", "ito-profile", allowed=False)
        for crate in ("ito-domain", "ito-ports", "ito-engine", "ito-runtime", "ito-ffi"):
            self.check_edge(crate, "ito-uniffi", allowed=False)
            self.check_edge("ito-uniffi", crate, allowed=False)
        for crate in ("ito-domain", "ito-ports", "ito-engine"):
            self.check_edge("ito-ffi", crate, allowed=False)

    def test_the_vault_stays_outside_storage_runtime_and_transfer_drivers(self):
        self.check_edge("ito-credentials", "ito-ports", allowed=True)
        for peer in ["ito-sqlite", "ito-fs", "ito-runtime", "ito-libtorrent", "ito-lt-sys"]:
            self.check_edge(peer, "ito-credentials", allowed=False)
            self.check_edge("ito-credentials", peer, allowed=False)

    def test_only_tracker_can_use_the_windows_trust_bridge(self):
        self.check_edge("ito-tracker", "ito-wintrust-sys", allowed=True)
        self.check_edge("ito-wintrust-sys", "ito-tracker", allowed=False)
        for peer in [
            "ito-runtime", "ito-engine", "ito-credentials", "ito-libtorrent", "ito-lt-sys",
            "ito-winfs-sys", "itod", "ito-ffi",
        ]:
            self.check_edge(peer, "ito-wintrust-sys", allowed=False)
            self.check_edge("ito-wintrust-sys", peer, allowed=False)

    def test_tracker_transport_stays_outside_the_engine_and_transfer_driver(self):
        for peer in ["ito-sqlite", "ito-fs", "ito-runtime", "ito-libtorrent", "ito-lt-sys"]:
            self.check_edge(peer, "ito-tracker", allowed=False)
            self.check_edge("ito-tracker", peer, allowed=False)
        self.check_edge("ito-tracker", "ito-credentials", allowed=False)
        self.check_edge("ito-credentials", "ito-tracker", allowed=True)

    def check_edge(self, source, target, *, allowed, kind="dependencies"):
        with self.subTest(source=source, target=target, kind=kind), tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "Cargo.toml").write_text(
                f'[workspace]\nresolver = "3"\nmembers = ["{source}", "{target}"]\n', encoding="utf-8")
            write_crate(root, target, "")
            write_crate(root, source,
                        f'[{kind}]\n{target} = {{ path = "../{target}" }}')
            result = check_workspace(root)
            if allowed:
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertIn("workspace (2 members, 1 internal declarations)", result.stdout)
            else:
                self.assert_rejected(result, f"{source} -> {target}: forbidden dependency")

    def test_dev_dependency_can_enable_features_on_the_same_package(self):
        with workspace(domain=(
            '[features]\ntest_support = []\n'
            '[dev-dependencies]\nito-domain = { path = ".", features = ["test_support"] }'
        )) as root:
            (root / "ito-domain/src/lib.rs").write_text(
                '#[cfg(feature = "test_support")] pub fn example() {}\n'
                '#[test] fn self_dev() { ito_domain::example(); }', encoding="utf-8")
            output = cargo(root, "test", "-p", "ito-domain", "--lib", "self_dev")
            self.assertIn("1 passed", output)
            result = check_workspace(root)
            self.assertEqual(result.returncode, 0, result.stderr)

    def test_dev_dependency_cannot_use_a_registry_copy_of_itself(self):
        with workspace(domain='[dev-dependencies]\nito-domain = "0.1"') as root:
            vendor_registry(root, {"ito-domain": ""})
            self.assert_rejected(check_workspace(root), "internal dependency must use a workspace path")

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
            vendor_registry(root, {"helper": '[dependencies]\nito-engine = "0.1"'})
            cargo(root, "check", "--tests")
            self.assert_rejected(check_workspace(root), "helper -> ito-engine: external package")

    def test_git_helper_cannot_hide_a_second_engine(self):
        for package in ["ordinary-backend", "ito-engine"]:
            with self.subTest(package=package), workspace(
                engine="[dependencies]\nmodel.workspace = true"
            ) as root:
                git_helper(root, package)
                (root / "ito-domain/src/lib.rs").write_text(
                    "#[test] fn reverse_edge() { assert_eq!(helper::example(), 42); }",
                    encoding="utf-8")
                output = cargo(root, "test", "-p", "ito-domain", "--lib", "reverse_edge")
                self.assertIn("1 passed", output)
                result = check_workspace(root)
                if package == "ito-engine":
                    self.assert_rejected(result, "ito-engine: reserved package name")
                else:
                    self.assertEqual(result.returncode, 0, result.stderr)

    def test_registry_helper_cannot_hide_a_reserved_name(self):
        for package in ["ito-engine", "ItO_other", "itod"]:
            with self.subTest(package=package), workspace(
                domain='[dev-dependencies]\nhelper = "0.1"'
            ) as root:
                vendor_registry(root, {"helper": f'[dependencies]\n{package} = "0.1"', package: ""})
                self.assert_rejected(check_workspace(root), f"{package}: reserved package name")

    def test_no_deps_omits_patch_resolution(self):
        with workspace() as root:
            self.assert_rejected(check_workspace(root, "--no-deps"), "--no-deps")


if __name__ == "__main__":
    unittest.main(verbosity=2)
