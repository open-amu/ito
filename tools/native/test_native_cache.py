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

    def prefixes(self, lane, family="plain", system="Linux", arch="X64", image="1"):
        script = re.search(r"^      id: scope\n.*?^      run: \|\n(.*?)(?=^    - )",
                           self.source, re.MULTILINE | re.DOTALL)
        self.assertIsNotNone(script)
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory) / "output"
            env = {"PATH": os.environ["PATH"], "GITHUB_OUTPUT": str(output),
                   "RUNNER_OS": system, "RUNNER_ARCH": arch, "ImageOS": "host",
                   "ImageVersion": image, "FAMILY": family, "LANE": lane}
            subprocess.run(["bash", "-euc", textwrap.dedent(script[1])], env=env, check=True)
            values = dict(line.split("=", 1) for line in output.read_text().splitlines())
        return tuple(values[name] for name in ("lane", "image", "family"))

    def test_concurrent_writers_are_distinct_but_prefer_compatible_objects(self):
        lane, image, family = self.prefixes("debug")
        previous = self.prefixes("debug", image="0")[0]
        self.assertTrue(previous.startswith(family))
        self.assertFalse(previous.startswith(image))
        self.assertTrue(lane.startswith(image))
        release, network = (self.prefixes(name)[0] for name in ("release", "network"))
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
