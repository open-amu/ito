"""Exercise the cache prefixes emitted by the composite action on hosted runners."""

import os
from pathlib import Path
import re
import subprocess
import tempfile
import textwrap
import unittest

ACTION = Path(__file__).resolve().parents[2] / ".github/actions/native-cache/action.yml"


class ObjectCacheTests(unittest.TestCase):
    def setUp(self):
        self.source = ACTION.read_text(encoding="utf-8")

    def prefixes(self, lane, family="plain", system="Linux", arch="X64", image="1", job="native"):
        script = re.search(r"^      id: scope\n.*?^      run: \|\n(.*?)(?=^    - )",
                           self.source, re.MULTILINE | re.DOTALL)
        self.assertIsNotNone(script)
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory) / "output"
            env = {"PATH": os.environ["PATH"], "GITHUB_OUTPUT": str(output), "GITHUB_JOB": job,
                   "RUNNER_OS": system, "RUNNER_ARCH": arch, "ImageOS": "host",
                   "ImageVersion": image, "FAMILY": family, "LANE": lane}
            subprocess.run(["bash", "-euc", textwrap.dedent(script[1])], env=env, check=True)
            values = dict(line.split("=", 1) for line in output.read_text().splitlines())
        return tuple(values[name] for name in ("lane", "image", "family"))

    def test_apple_boost_is_per_job_and_linux_retains_its_shared_source_key(self):
        action = (ACTION.parents[1] / "prepare-native/action.yml").read_text(encoding="utf-8")
        self.assertIn("path: target/native-src/*.tar.bz2\n", action)
        self.assertIn("key: ${{ runner.os == 'macOS' && format('{0}-', github.job) || '' }}"
                      "boost-source-${{ runner.os }}-${{ hashFiles('native/ito-lt-sys/sources.lock') }}\n", action)
        self.assertNotIn("restore-keys:", action)

    def test_even_the_widest_apple_restore_prefix_is_private_to_its_job(self):
        jobs = [("macos_debug", "debug"), ("macos_ios", "ios"), ("macos_release", "release")]
        scopes = [self.prefixes(lane, system="macOS", arch="ARM64", job=job) for job, lane in jobs]
        for index, (job, lane) in enumerate(jobs):
            current, image, family = scopes[index]
            previous = self.prefixes(lane, system="macOS", arch="ARM64", job=job, image="0")[0]
            with self.subTest(job=job):
                self.assertTrue(family.startswith(job + "-"))
                self.assertTrue(current.startswith(image))
                self.assertTrue(previous.startswith(family))
                self.assertFalse(previous.startswith(image))
                for key in (current, previous):
                    self.assertEqual([i for i, scope in enumerate(scopes) if key.startswith(scope)], [index])

    def test_concurrent_writers_are_distinct_but_prefer_compatible_objects(self):
        lane, image, family = self.prefixes("debug")
        self.assertEqual(family, "native-objects-v2-Linux-X64-plain-")
        previous = self.prefixes("debug", image="0")[0]
        self.assertTrue(previous.startswith(family))
        self.assertFalse(previous.startswith(image))
        self.assertTrue(lane.startswith(image))
        release = self.prefixes("release")[0]
        network = self.prefixes("network", job="network")[0]
        self.assertEqual(len({lane, release, network}), 3)
        for other in (release, network):
            self.assertTrue(other.startswith(image))
            self.assertFalse(other.startswith(lane))

    def test_fallback_cannot_mix_architectures_systems_or_sanitizers(self):
        scopes = [self.prefixes("debug"), self.prefixes("debug", arch="ARM64"),
                  self.prefixes("debug", system="macOS"),
                  self.prefixes("address", "address"), self.prefixes("undefined", "undefined")]
        for index, (lane, _, _) in enumerate(scopes):
            self.assertEqual([i for i, prefixes in enumerate(scopes) if lane.startswith(prefixes)],
                             [index])

    def test_restore_prefers_the_same_lane_and_resets_only_statistics(self):
        for key in ("family", "lane"):
            self.assertIn(f"        {key.upper()}: ${{{{ inputs.{key} }}}}\n", self.source)
        restore = self.source.split("uses: actions/cache@v4\n", 1)[1]
        settings, following = restore.split("\n    - ", 1)
        self.assertIn("key: ${{ steps.scope.outputs.lane }}${{ hashFiles(", settings)
        keys = settings.split("restore-keys: |\n", 1)[1].splitlines()
        self.assertEqual([key.strip() for key in keys], [
            "${{ steps.scope.outputs.lane }}",
            "${{ steps.scope.outputs.image }}",
            "${{ steps.scope.outputs.family }}",
        ])
        self.assertIn("run: ccache --zero-stats\n", following)
        self.assertNotIn("if:", following)
        self.assertNotIn("--clear", self.source)


if __name__ == "__main__":
    unittest.main()
