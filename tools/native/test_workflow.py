"""Exercise the actual branch protection decision without a hosted runner."""

from pathlib import Path
import subprocess
import textwrap
import unittest


WORKFLOW = Path(__file__).resolve().parents[2] / ".github/workflows/ci.yml"


class NativeWorkflowTests(unittest.TestCase):
    def test_one_macos_allocation_covers_core_and_both_native_modes(self):
        workflow = WORKFLOW.read_text(encoding="utf-8")
        self.assertEqual(workflow.count("runs-on: macos-latest"), 1)
        self.assertNotIn("macos-latest]", workflow)
        mac = workflow.split("\n  macos:\n")[1].split("\n  native_changes:")[0]
        self.assertIn("uses: ./.github/actions/check-core", mac)
        self.assertIn("uses: ./.github/actions/prepare-native", mac)
        for mode, option in (("debug", ""), ("release", " --release")):
            self.assertIn(f"run: ./tools/check.sh native{option}\n", mac)
            self.assertIn(f"steps.{mode}.outcome", mac)

    def test_only_complete_coverage_or_an_explicit_skip_passes_the_gate(self):
        workflow = WORKFLOW.read_text(encoding="utf-8")
        gate = workflow.split("\n  native_result:\n")[1]
        self.assertIn("if: always()", gate)
        script = textwrap.dedent(gate.split("run: |\n")[1])
        names = ("DETECTION", "MACOS", "REQUIRED", "DEBUG", "RELEASE", "MATRIX")

        def check(values, allowed):
            result = subprocess.run(["bash", "-eu", "-c", script], env=dict(zip(names, values)))
            self.assertEqual(result.returncode, 0 if allowed else 1, values)

        for required, result in (("true", "success"), ("false", "skipped")):
            valid = ["success", "success", required, result, result, result]
            check(valid, True)
            for index, original in enumerate(valid):
                for replacement in ("failure", "abandoned", "cancelled", "skipped",
                                    "success", "true", "false", ""):
                    if replacement != original:
                        invalid = valid.copy()
                        invalid[index] = replacement
                        check(invalid, False)
