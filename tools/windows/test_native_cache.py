"""Exercise the Windows cache boundary without a compiler or network access."""

import hashlib
import io
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch
import zipfile

import native_cache as cache

ROOT = Path(__file__).resolve().parents[2]


class NativeCacheTests(unittest.TestCase):
    @patch.dict(os.environ, CMAKE_CXX_COMPILER_LAUNCHER="ccache.exe")
    @patch("native_cache.subprocess.check_output")
    def test_cold_and_warm_caches_pass_but_an_unused_launcher_fails(self, command):
        for direct, preprocessed, misses in ((0, 0, 3), (4, 0, 0), (0, 1, 0), (0, 0, 0)):
            command.return_value = (f"direct_cache_hit\t{direct}\npreprocessed_cache_hit\t{preprocessed}\n"
                                    f"cache_miss\t{misses}\nfiles_in_cache\t1000\n")
            with self.subTest(direct=direct, preprocessed=preprocessed, misses=misses):
                with patch("sys.stdout", new_callable=io.StringIO) as output:
                    if direct or preprocessed or misses:
                        cache.report()
                    else:
                        with self.assertRaisesRegex(SystemExit, "No cacheable"):
                            cache.report()
                    self.assertIn(f"{direct + preprocessed} hits, {misses} misses", output.getvalue())
                command.assert_called_with(["ccache.exe", "--print-stats"], encoding="utf-8")

    def test_modes_toolsets_and_sdks_never_share_a_restore_prefix(self):
        prefixes = []
        for mode in ("release", "address"):
            for toolset in ("14.44.35207", "14.45.10000"):
                for sdk in ("10.0.26100.0", "10.0.22621.0"):
                    with patch.dict(os.environ, VCToolsVersion=toolset, WindowsSDKVersion=sdk + "\\"):
                        key = cache.prefix(mode)
                        self.assertNotIn("\\", key)
                        self.assertIn(cache.VERSION, key)
                        self.assertFalse(any(key.startswith(old) or old.startswith(key) for old in prefixes))
                        prefixes.append(key)

    def test_missing_or_malformed_versions_cannot_produce_a_restore_key(self):
        for name in ("VCToolsVersion", "WindowsSDKVersion"):
            with patch.dict(os.environ, VCToolsVersion="14.44.35207", WindowsSDKVersion="10.0.26100.0"):
                del os.environ[name]
                with self.assertRaises(KeyError):
                    cache.prefix("release")
                for value in ("", "latest", "1.2\noutput=other", "1..2"):
                    os.environ[name] = value
                    with self.assertRaises(ValueError):
                        cache.prefix("release")

    def test_wrong_digest_cannot_create_a_launcher_or_touch_existing_objects(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            objects = root / "ccache"
            objects.mkdir()
            with self.assertRaisesRegex(ValueError, "SHA-256"):
                cache.install(b"not a zip file", root)
            self.assertEqual(list(root.iterdir()), [objects])
            self.assertEqual(list(objects.iterdir()), [])

    def test_only_the_verified_executable_is_installed_outside_the_restored_cache(self):
        data = io.BytesIO()
        with zipfile.ZipFile(data, "w") as archive:
            archive.writestr(f"{cache.PACKAGE}/ccache.exe", b"verified")
            archive.writestr("ccache.conf", b"untrusted")
        digest = hashlib.sha256(data.getvalue()).hexdigest()
        with tempfile.TemporaryDirectory() as folder, patch.object(cache, "SHA256", digest):
            root = Path(folder)
            env = cache.install(data.getvalue(), root)
            executable = Path(env["CMAKE_C_COMPILER_LAUNCHER"])
            config = Path(env["CCACHE_CONFIGPATH"])
            self.assertEqual(env["CMAKE_CXX_COMPILER_LAUNCHER"], executable.as_posix())
            self.assertEqual(executable.read_bytes(), b"verified")
            self.assertEqual(config.read_bytes(), b"")
            self.assertEqual(executable.parent, config.parent)
            self.assertEqual(Path(env["CCACHE_DIR"]), root / "ccache")
            self.assertNotIn(root / "ccache", executable.parents)
            self.assertEqual(env["CCACHE_COMPILERCHECK"], "content")


class PreparationTests(unittest.TestCase):
    @patch.dict(os.environ, VCToolsVersion="14.44.35207", WindowsSDKVersion="10.0.26100.0")
    def test_jobs_with_the_same_toolset_and_sdk_restore_only_their_own_objects(self):
        action = (ROOT / ".github/actions/prepare-windows-native/action.yml").read_text(encoding="utf-8")
        restore = action.split("path: ${{ runner.temp }}/ccache\n", 1)[1].split("\n    - ", 1)[0]
        key, prefix = (line.strip().split(": ", 1)[1] for line in restore.splitlines())
        jobs = [("windows_workspace", "release"), ("windows_contracts", "release"),
                ("windows_address_workspace", "address"), ("windows_address_contracts", "address")]

        def expand(value, job, mode):
            return value.replace("${{ github.job }}", job).replace(
                "${{ steps.scope.outputs.prefix }}", cache.prefix(mode))

        for job, mode in jobs:
            archive = expand(key, job, mode)
            matches = [name for name, kind in jobs if archive.startswith(expand(prefix, name, kind))]
            self.assertEqual(matches, [job])

    def test_each_check_uses_visual_studio_x64_and_its_own_ninja(self):
        shell = (ROOT / "tools/windows/msvc.ps1").read_text(encoding="utf-8")
        for part in ("vswhere.exe", "Microsoft.VisualStudio.Component.VC.Tools.x86.x64",
                     "Microsoft.VisualStudio.Component.VC.CMake.Project",
                     "Enter-VsDevShell -VsInstallPath $vs", "-arch=x64 -host_arch=x64",
                     r"Common7\IDE\CommonExtensions\Microsoft\CMake\Ninja", '$env:PATH = "$ninja;$env:PATH"'):
            self.assertIn(part, shell)

    def test_only_boost_and_matching_object_data_are_restored_for_offline_checks(self):
        action = (ROOT / ".github/actions/prepare-windows-native/action.yml").read_text(encoding="utf-8")
        self.assertNotIn("continue-on-error:", action)
        self.assertEqual([line.strip() for line in action.splitlines() if "uses:" in line],
                         ["uses: actions/cache@v4"] * 2)
        self.assertIn("cargo fetch --locked\n", action)
        self.assertIn("cargo fetch --locked --manifest-path tests/Cargo.toml\n", action)
        self.assertIn("path: target/native-src/*.tar.bz2\n", action)
        self.assertIn("key: ${{ github.job }}-boost-source-${{ runner.os }}-"
                      "${{ hashFiles('native/ito-lt-sys/sources.lock') }}\n", action)
        self.assertEqual(action.count("restore-keys:"), 1)
        self.assertIn("python -X utf8 -B tools/native/fetch.py\n", action)
        self.assertIn("MODE: ${{ inputs.mode }}\n", action)
        self.assertIn("CARGO_NET_OFFLINE=true", action)
        self.assertIn(". ./tools/windows/msvc.ps1\n        python -X utf8 -B tools/windows/native_cache.py $env:MODE\n",
                      action)
        restore = action.split("path: ${{ runner.temp }}/ccache\n", 1)[1].split("\n    - ", 1)[0]
        # Both Release jobs use the same MSVC mode, SDK and toolset.
        prefix = "${{ github.job }}-${{ steps.scope.outputs.prefix }}"
        self.assertIn("key: " + prefix + "${{ hashFiles(", restore)
        self.assertTrue(restore.endswith("restore-keys: " + prefix))


if __name__ == "__main__":
    unittest.main()
