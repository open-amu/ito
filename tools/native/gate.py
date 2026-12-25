"""Decide the single required CI check from the plan and every job result.

A required job or macOS section must succeed. One outside the planned
scope must be reported as skipped, so a mistyped condition cannot pass
by running nothing. Cancelled or abandoned runners always fail.
"""

import json
import os
import sys

SCOPES = ("native", "platform", "macos", "macos_release")
JOBS = ("core", "windows_core", "native", "network", "platforms", "macos")
MACOS_SECTIONS = ("darwin", "ios", "simulator", "core", "debug", "release")


def requirements(scope: dict[str, bool]) -> tuple[dict[str, bool], dict[str, bool]]:
    """Which jobs and macOS sections must succeed for this plan."""
    jobs = {
        "core": True,
        "windows_core": True,
        "native": scope["native"],
        "network": scope["native"],
        "platforms": scope["platform"],
        "macos": scope["macos"],
    }
    sections = {
        "darwin": scope["platform"],
        "ios": scope["platform"],
        "simulator": scope["platform"],
        "core": True,
        "debug": scope["native"],
        "release": scope["native"] and scope["macos_release"],
    }
    return jobs, sections


def problems(needs: dict) -> list[str]:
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

    errors = []
    unexpected = sorted(set(needs) - {"plan", *JOBS})
    if unexpected:
        errors.append(f"jobs outside the gate: {', '.join(unexpected)}")

    def expect(label: str, actual, required: bool) -> None:
        wanted = "success" if required else "skipped"
        if actual != wanted:
            errors.append(f"{label}: expected {wanted}, got {actual!r}")

    jobs, sections = requirements(scope)
    for job in JOBS:
        expect(job, (needs.get(job) or {}).get("result"), jobs[job])
    if scope["macos"]:
        steps = (needs.get("macos") or {}).get("outputs") or {}
        for section in MACOS_SECTIONS:
            expect(f"macos.{section}", steps.get(section), sections[section])
    return errors


if __name__ == "__main__":
    found = problems(json.loads(os.environ["NEEDS"]))
    for problem in found:
        print(f"::error::{problem}")
    if found:
        sys.exit(1)
    print("PASS: every planned job and macOS section succeeded")
