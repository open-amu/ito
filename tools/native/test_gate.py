"""Exercise the single required check against every planned scope."""

from itertools import product
import json
import os
from pathlib import Path
import subprocess
import sys
import unittest

from gate import JOBS, SCOPES, problems as check, requirements

OUTCOMES = ("success", "failure", "cancelled", "skipped", "abandoned", "", None)
PR = ("pull_request", "refs/pull/7/merge")
MAIN = ("push", "refs/heads/main")
TRIGGERS = (
    (PR, False),
    (("pull_request", "refs/heads/main"), False),
    (MAIN, True),
    (("push", "refs/heads/other"), False),
    (("push", "refs/tags/main"), False),
    (("workflow_dispatch", "refs/heads/other"), True),
    (("workflow_dispatch", "refs/tags/test"), True),
)
WINDOWS = {"windows_workspace": ("native", "local", "admin"), "windows_contracts": ("native",),
           "windows_address_workspace": ("native",), "windows_address_contracts": ("native",)}
IOS = ("darwin", "ios", "simulator", "device_engine", "sim_engine")


def planned(scope: dict[str, bool], trigger=PR) -> dict:
    """The job results a correct run reports for this plan."""
    jobs, sections = requirements(scope, *trigger)
    needs = {"plan": {"result": "success",
                      "outputs": {name: str(scope[name]).lower() for name in SCOPES}}}
    for job in JOBS:
        needs[job] = {"result": "success" if jobs[job] else "skipped", "outputs": {}}
    for job, names in {**WINDOWS, "macos_core": ("core",), "macos_debug": ("debug",)}.items():
        if jobs[job]:
            needs[job]["outputs"] = dict.fromkeys(names, "success")
    if jobs["macos_release"]:
        needs["macos_release"]["outputs"] = {"release": "success"}
    if jobs["macos_ios"]:
        needs["macos_ios"]["outputs"] = {
            section: "success" if sections[section] else "skipped" for section in IOS}
    return needs


def problems(needs, event, ref):
    # Simulate a matching event. The CLI tests also send mismatched events.
    plan = needs.get("plan") or {}
    draft = (plan.get("outputs") or {}).get("macos") == "false"
    return check(needs, event, ref, str(draft).lower())


def scopes():
    for values in product((True, False), repeat=len(SCOPES)):
        yield dict(zip(SCOPES, values))


def consistent(scope):
    return scope["windows"] or not (scope["native"] or scope["platform"])


class GateTests(unittest.TestCase):
    def test_parallel_apple_and_windows_release_have_independent_receipts(self):
        expected = {
            "windows_workspace": ("native", "local", "admin"),
            "windows_contracts": ("native",),
            "macos_core": ("core",),
            "macos_debug": ("debug",),
            "macos_ios": ("darwin", "ios", "simulator", "device_engine", "sim_engine"),
        }
        for trigger in (PR, MAIN, ("workflow_dispatch", "refs/heads/feature")):
            scope = dict.fromkeys(SCOPES, True)
            required = dict(expected)
            if trigger != PR:
                required["windows_address_workspace"] = ("native",)
                required["windows_address_contracts"] = ("native",)
            for job, names in required.items():
                needs = planned(scope, trigger)
                self.assertIn(job, needs)
                self.assertEqual(needs[job], {"result": "success", "outputs": dict.fromkeys(names, "success")})
                self.assertEqual(problems(needs, *trigger), [])
                for outcome in OUTCOMES[1:]:
                    bad = planned(scope, trigger)
                    if outcome is None:
                        del bad[job]
                    else:
                        bad[job]["result"] = outcome
                    self.assertIn(f"{job}: expected success, got {outcome!r}", problems(bad, *trigger))
                    for section in names:
                        bad = planned(scope, trigger)
                        if outcome is None:
                            del bad[job]["outputs"][section]
                        else:
                            bad[job]["outputs"][section] = outcome
                        self.assertEqual(problems(bad, *trigger),
                                         [f"{job}.{section}: expected success, got {outcome!r}"])

    def test_every_plan_requires_windows_for_native_or_platform_and_address_only_on_main_or_dispatch(self):
        for scope, (trigger, address) in product(scopes(), TRIGGERS):
            with self.subTest(scope=scope, trigger=trigger):
                needs = planned(scope, trigger)
                errors = problems(needs, *trigger)
                if not consistent(scope):
                    self.assertTrue(any(error.startswith("plan.windows:") for error in errors))
                    continue
                if address and not scope["macos"]:
                    self.assertTrue(any(error.startswith("plan.macos:") for error in errors))
                    continue
                self.assertEqual(errors, [])
                for job in ("windows_workspace", "windows_contracts"):
                    self.assertEqual(needs[job]["result"], "success" if scope["windows"] else "skipped")
                for job, selected in (("macos_core", True), ("macos_debug", scope["native"]),
                                      ("macos_ios", scope["native"] or scope["platform"])):
                    expected = scope["macos"] and selected
                    self.assertEqual(needs[job]["result"], "success" if expected else "skipped")
                    missing = needs.copy()
                    del missing[job]
                    self.assertNotEqual(problems(missing, *trigger), [])
                if needs["macos_ios"]["result"] == "success":
                    for name in IOS:
                        selected = scope["native" if name.endswith("_engine") else "platform"]
                        self.assertEqual(needs["macos_ios"]["outputs"][name],
                                         "success" if selected else "skipped")
                for job in ("windows_address_workspace", "windows_address_contracts"):
                    self.assertEqual(needs[job]["result"],
                                     "success" if scope["windows"] and address else "skipped")

    def test_linux_volume_replay_is_required_even_on_the_smallest_plan(self):
        needs = planned(dict.fromkeys(SCOPES, False))
        needs.pop("core_replay", None)
        self.assertEqual(problems(needs, *PR), ["core_replay: expected success, got None"])

    def test_native_scope_needs_both_the_regular_build_and_the_linux_volume_run(self):
        for required in (False, True):
            scope = dict.fromkeys(SCOPES, required)
            expected = "success" if required else "skipped"
            for job in ("native", "native_replay"):
                needs = planned(scope)
                needs.pop(job, None)
                self.assertEqual(problems(needs, *PR), [f"{job}: expected {expected}, got None"])

    def test_native_jobs_need_android_and_both_ios_engine_checks(self):
        for native in (True, False):
            scope = dict.fromkeys(SCOPES, True)
            scope.update(native=native, platform=not native)
            jobs, sections = requirements(scope, *PR)
            self.assertIs(jobs.get("android"), native)
            for name in ("device_engine", "sim_engine"):
                self.assertIs(sections.get(name), native)
                needs = planned(scope)
                needs["macos_ios"]["outputs"].pop(name, None)
                self.assertEqual(problems(needs, *PR),
                                 [f"macos_ios.{name}: expected {'success' if native else 'skipped'}, got None"])

    def test_windows_core_cannot_be_skipped_even_when_all_optional_jobs_are_skipped(self):
        needs = planned(dict.fromkeys(SCOPES, False))
        needs["windows_core"]["result"] = "skipped"
        self.assertEqual(problems(needs, *PR), ["windows_core: expected success, got 'skipped'"])

    def test_any_other_job_result_fails(self):
        for scope, trigger in product(scopes(), (PR, MAIN, ("workflow_dispatch", "refs/heads/test"))):
            if not consistent(scope) or (trigger != PR and not scope["macos"]):
                continue
            valid = planned(scope, trigger)
            for job in JOBS:
                for outcome in OUTCOMES:
                    if outcome == valid[job]["result"]:
                        continue
                    needs = planned(scope, trigger)
                    needs[job]["result"] = outcome
                    with self.subTest(scope=scope, trigger=trigger, job=job, outcome=outcome):
                        self.assertNotEqual(problems(needs, *trigger), [])

    def test_a_successful_windows_job_needs_each_section_to_succeed(self):
        scope = dict.fromkeys(SCOPES, True)
        for job, names in WINDOWS.items():
            for name in names:
                for outcome in OUTCOMES[1:]:
                    needs = planned(scope, MAIN)
                    needs[job]["outputs"][name] = outcome
                    with self.subTest(job=job, section=name, outcome=outcome):
                        self.assertEqual(problems(needs, *MAIN),
                                         [f"{job}.{name}: expected success, got {outcome!r}"])
                needs = planned(scope, MAIN)
                del needs[job]["outputs"][name]
                self.assertNotEqual(problems(needs, *MAIN), [])
            needs = planned(scope, MAIN)
            del needs[job]["outputs"]
            self.assertEqual(len(problems(needs, *MAIN)), len(names))

    def test_any_other_macos_section_outcome_fails(self):
        for scope in scopes():
            if not scope["macos"] or not consistent(scope):
                continue
            valid = planned(scope)["macos_ios"]["outputs"]
            for section in valid:
                missing = planned(scope)
                del missing["macos_ios"]["outputs"][section]
                self.assertNotEqual(problems(missing, *PR), [])
                for outcome in OUTCOMES:
                    if outcome == valid[section]:
                        continue
                    needs = planned(scope)
                    needs["macos_ios"]["outputs"][section] = outcome
                    with self.subTest(scope=scope, section=section, outcome=outcome):
                        self.assertNotEqual(problems(needs, *PR), [])

    def test_a_missing_or_malformed_plan_fails(self):
        scope = dict.fromkeys(SCOPES, True)
        for outcome in OUTCOMES[1:]:
            needs = planned(scope)
            needs["plan"]["result"] = outcome
            self.assertNotEqual(problems(needs, *PR), [])
        for name in SCOPES:
            needs = planned(scope)
            del needs["plan"]["outputs"][name]
            self.assertNotEqual(problems(needs, *PR), [])
            for value in ("", "yes", "True", None):
                needs = planned(scope)
                needs["plan"]["outputs"][name] = value
                with self.subTest(name=name, value=value):
                    self.assertNotEqual(problems(needs, *PR), [])
        self.assertNotEqual(problems({}, *PR), [])

    def test_an_absent_job_or_an_unlisted_job_fails(self):
        scope = dict.fromkeys(SCOPES, True)
        for job in JOBS:
            needs = planned(scope)
            del needs[job]
            with self.subTest(job=job):
                self.assertNotEqual(problems(needs, *PR), [])
        needs = planned(scope)
        needs["extra"] = {"result": "success", "outputs": {}}
        self.assertNotEqual(problems(needs, *PR), [])

    def test_macos_release_has_an_independent_result_and_cannot_drop_out_of_a_full_run(self):
        for (trigger, full), native in product(TRIGGERS, (False, True)):
            with self.subTest(trigger=trigger, native=native):
                scope = dict.fromkeys(SCOPES, True)
                scope.update(native=native, macos_release=full)
                needs = planned(scope, trigger)
                self.assertIn("macos_release", needs)
                for name in ('macos_core', 'macos_debug', 'macos_ios'):
                    self.assertNotIn('release', needs[name]['outputs'])
                report = needs["macos_release"]
                expected = "success" if native and full else "skipped"
                self.assertEqual(report["result"], expected)
                self.assertEqual(problems(needs, *trigger), [])
                # A stale plan cannot omit the extra check on a manual run,
                # nor can it add a Release build to a pull request.
                needs["plan"]["outputs"]["macos_release"] = str(not full).lower()
                report["result"] = "skipped" if expected == "success" else "success"
                self.assertNotEqual(problems(needs, *trigger), [])
                report["result"] = expected
                if native and full:
                    self.assertEqual(report["outputs"], {"release": "success"})
                    for outcome in OUTCOMES[1:]:
                        report["outputs"]["release"] = outcome
                        self.assertNotEqual(problems(needs, *trigger), [])
                    del report["outputs"]
                    self.assertNotEqual(problems(needs, *trigger), [])

    def test_macos_release_is_required_only_with_native_changes(self):
        scope = dict(native=False, platform=False, windows=True, macos=True, macos_release=True)
        jobs, _ = requirements(scope, *MAIN)
        self.assertFalse(jobs["macos_release"])
        jobs, _ = requirements(dict(scope, native=True, macos_release=False), *PR)
        self.assertTrue(jobs["macos_debug"])
        self.assertFalse(jobs["macos_release"])

    def test_cli_uses_the_github_event_and_ref_even_when_plan_outputs_claim_otherwise(self):
        scope = dict.fromkeys(SCOPES, True)
        for (event, ref), address in TRIGGERS:
            with self.subTest(event=event, ref=ref):
                for job in ("windows_address_workspace", "windows_address_contracts"):
                    needs = planned(scope, MAIN if address else PR)
                    needs["plan"]["outputs"][job] = str(not address).lower()
                    result = run_gate(needs, event, ref)
                    self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                    needs[job]["result"] = "skipped" if address else "success"
                    result = run_gate(needs, event, ref)
                    self.assertEqual(result.returncode, 1)
                    self.assertIn(f"::error::{job}:", result.stdout)

    def test_ready_pull_request_cannot_claim_the_draft_apple_exemption(self):
        for draft in ("true", "false", ""):
            for mac in (True, False):
                scope = dict.fromkeys(SCOPES, True)
                scope["macos"] = mac
                result = run_gate(planned(scope), *PR, draft=draft)
                valid = draft == ("false" if mac else "true")
                self.assertEqual(result.returncode, 0 if valid else 1, result.stdout)
                if not valid:
                    self.assertIn("::error::plan.macos:", result.stdout)

    def test_cli_rejects_missing_github_context_even_when_all_jobs_appear_complete(self):
        for event, ref in ((None, PR[1]), (PR[0], None)):
            with self.subTest(event=event, ref=ref):
                result = run_gate(planned(dict.fromkeys(SCOPES, True)), event, ref)
                self.assertEqual(result.returncode, 1)
                self.assertIn("::error::missing GitHub event or ref", result.stdout)


def run_gate(needs, event, ref, *, draft='false'):
    env = {k: v for k, v in os.environ.items() if k not in ("GITHUB_EVENT_NAME", "GITHUB_REF")}
    env["NEEDS"] = json.dumps(needs)
    env["PR_DRAFT"] = draft
    if event is not None:
        env["GITHUB_EVENT_NAME"] = event
    if ref is not None:
        env["GITHUB_REF"] = ref
    return subprocess.run([sys.executable, "-B", Path(__file__).with_name("gate.py")],
                          env=env, capture_output=True, text=True)


if __name__ == "__main__":
    unittest.main()
