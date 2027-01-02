"""Decide the single required CI check from the plan and every job result.

A required job or section must succeed. One outside the planned
scope must be reported as skipped, so a mistyped condition cannot pass
by running nothing. Cancelled or abandoned runners always fail.
"""

import json
import os
import sys

SCOPES = ("native", "platform", "windows", "macos", "macos_release")
WINDOWS_SECTIONS = {
    "windows_workspace": ("native", "local", "admin"),
    "windows_contracts": ("native",),
    "windows_address_workspace": ("native",),
    "windows_address_contracts": ("native",),
}
REQUIRED_SECTIONS = {**WINDOWS_SECTIONS, "macos_core": ("core",), "macos_debug": ("debug",),
                     "macos_release": ("release",)}
JOBS = ("core", "core_replay", "windows_core", "native", "native_replay", "network", "platforms",
        "android", *REQUIRED_SECTIONS, "macos_ios")


def full_run(event: str, ref: str) -> bool:
    return event == "workflow_dispatch" or (event == "push" and ref == "refs/heads/main")


def requirements(scope: dict[str, bool], event: str, ref: str) -> tuple[dict[str, bool], dict[str, bool]]:
    """Which jobs and macOS sections must succeed for this plan and GitHub event."""
    # Independently check the Release job guard. A stale plan must not
    # turn a skipped Release into a successful manual run.
    full = full_run(event, ref)
    jobs = {
        "core": True,
        "core_replay": True,
        "windows_core": True,
        "native": scope["native"],
        "native_replay": scope["native"],
        "network": scope["native"],
        "platforms": scope["platform"],
        "android": scope["native"],
        "windows_workspace": scope["windows"],
        "windows_contracts": scope["windows"],
        "windows_address_workspace": scope["windows"] and full,
        "windows_address_contracts": scope["windows"] and full,
        "macos_core": scope["macos"],
        "macos_debug": scope["macos"] and scope["native"],
        "macos_ios": scope["macos"] and (scope["platform"] or scope["native"]),
        "macos_release": scope["native"] and full,
    }
    sections = {
        "darwin": scope["platform"],
        "ios": scope["platform"],
        "simulator": scope["platform"],
        "device_engine": scope["native"],
        "sim_engine": scope["native"],
    }
    return jobs, sections


def problems(needs: dict, event: str, ref: str, draft: str) -> list[str]:
    if not event or not ref:
        return ["missing GitHub event or ref"]
    plan = needs.get("plan") or {}
    if plan.get("result") != "success":
        return [f"plan: expected success, got {plan.get('result')!r}"]
    outputs = plan.get("outputs") or {}
    scope = {}
    for name in SCOPES:
        value = outputs.get(name)
        if value not in ("true", "false"):
            return [f"plan.{name}: expected true or false, got {value!r}"]
        scope[name] = value == "true"
    if not scope["windows"] and (scope["native"] or scope["platform"]):
        return ["plan.windows: native or platform changes require Windows"]

    errors = []
    unexpected = sorted(set(needs) - {"plan", *JOBS})
    if unexpected:
        errors.append(f"jobs outside the gate: {', '.join(unexpected)}")

    def expect(label: str, actual, required: bool) -> None:
        wanted = "success" if required else "skipped"
        if actual != wanted:
            errors.append(f"{label}: expected {wanted}, got {actual!r}")

    jobs, sections = requirements(scope, event, ref)
    if event == "pull_request" and draft != ("false" if scope["macos"] else "true"):
        errors.append("plan.macos: inconsistent with pull request draft status")
    if not scope["macos"] and full_run(event, ref):
        errors.append("plan.macos: a full run requires Apple checks")
    for job in JOBS:
        report = needs.get(job) or {}
        expect(job, report.get("result"), jobs[job])
        if jobs[job] and job in REQUIRED_SECTIONS:
            steps = report.get("outputs") or {}
            for section in REQUIRED_SECTIONS[job]:
                expect(f"{job}.{section}", steps.get(section), True)
    if jobs["macos_ios"]:
        steps = (needs.get("macos_ios") or {}).get("outputs") or {}
        for section, required in sections.items():
            expect(f"macos_ios.{section}", steps.get(section), required)
    return errors


if __name__ == "__main__":
    found = problems(json.loads(os.environ["NEEDS"]), os.environ.get("GITHUB_EVENT_NAME", ""),
                     os.environ.get("GITHUB_REF", ""), os.environ.get("PR_DRAFT", ""))
    for problem in found:
        print(f"::error::{problem}")
    if found:
        sys.exit(1)
    print("PASS: every planned job and required section succeeded")
