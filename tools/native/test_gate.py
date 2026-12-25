"""Exercise the single required check against every planned scope."""

from itertools import product
import unittest

from gate import JOBS, MACOS_SECTIONS, SCOPES, problems, requirements

OUTCOMES = ("success", "failure", "cancelled", "skipped", "abandoned", "", None)


def planned(scope: dict[str, bool]) -> dict:
    """The job results a correct run reports for this plan."""
    jobs, sections = requirements(scope)
    needs = {"plan": {"result": "success",
                      "outputs": {name: str(scope[name]).lower() for name in SCOPES}}}
    for job in JOBS:
        needs[job] = {"result": "success" if jobs[job] else "skipped", "outputs": {}}
    if scope["macos"]:
        needs["macos"]["outputs"] = {
            section: "success" if sections[section] else "skipped" for section in MACOS_SECTIONS}
    return needs


def scopes():
    for values in product((True, False), repeat=len(SCOPES)):
        yield dict(zip(SCOPES, values))


class GateTests(unittest.TestCase):
    def test_a_complete_run_passes_for_every_plan(self):
        for scope in scopes():
            with self.subTest(scope=scope):
                self.assertEqual(problems(planned(scope)), [])

    def test_windows_core_cannot_be_skipped_even_when_all_optional_jobs_are_skipped(self):
        needs = planned(dict.fromkeys(SCOPES, False))
        needs["windows_core"]["result"] = "skipped"
        self.assertEqual(problems(needs), ["windows_core: expected success, got 'skipped'"])

    def test_any_other_job_result_fails(self):
        for scope in scopes():
            valid = planned(scope)
            for job in JOBS:
                for outcome in OUTCOMES:
                    if outcome == valid[job]["result"]:
                        continue
                    needs = planned(scope)
                    needs[job]["result"] = outcome
                    with self.subTest(scope=scope, job=job, outcome=outcome):
                        self.assertNotEqual(problems(needs), [])

    def test_any_other_macos_section_outcome_fails(self):
        for scope in scopes():
            if not scope["macos"]:
                continue
            valid = planned(scope)["macos"]["outputs"]
            for section in MACOS_SECTIONS:
                for outcome in OUTCOMES:
                    if outcome == valid[section]:
                        continue
                    needs = planned(scope)
                    needs["macos"]["outputs"][section] = outcome
                    with self.subTest(scope=scope, section=section, outcome=outcome):
                        self.assertNotEqual(problems(needs), [])

    def test_a_missing_or_malformed_plan_fails(self):
        scope = dict.fromkeys(SCOPES, True)
        for outcome in OUTCOMES[1:]:
            needs = planned(scope)
            needs["plan"]["result"] = outcome
            self.assertNotEqual(problems(needs), [])
        for name in SCOPES:
            for value in ("", "yes", "True", None):
                needs = planned(scope)
                needs["plan"]["outputs"][name] = value
                with self.subTest(name=name, value=value):
                    self.assertNotEqual(problems(needs), [])
        self.assertNotEqual(problems({}), [])

    def test_an_absent_job_or_an_unlisted_job_fails(self):
        scope = dict.fromkeys(SCOPES, True)
        for job in JOBS:
            needs = planned(scope)
            del needs[job]
            with self.subTest(job=job):
                self.assertNotEqual(problems(needs), [])
        needs = planned(scope)
        needs["extra"] = {"result": "success", "outputs": {}}
        self.assertNotEqual(problems(needs), [])

    def test_macos_release_is_required_only_with_native_changes(self):
        _, sections = requirements(dict(native=False, platform=False, macos=True, macos_release=True))
        self.assertFalse(sections["release"])
        _, sections = requirements(dict(native=True, platform=False, macos=True, macos_release=False))
        self.assertTrue(sections["debug"])
        self.assertFalse(sections["release"])


if __name__ == "__main__":
    unittest.main()
