"""Give Linux startup children the whole descriptor budget, including UBSan's share."""

import json
import os
import subprocess
import sys
from pathlib import Path

from compilation import audit as audit_compilation
from provenance import archive
from sources import ROOT, require

START_TEST = "ITO_PROFILE_START_TEST"
START_CASES = (
    "a_granted_start_without_descriptors_recovers_its_selection_and_releases",
    "eight_starts_near_the_descriptor_limit_keep_their_choices_and_release",
    "a_pause_at_first_completion_survives_startup_descriptor_exhaustion",
)


def startup_binary(messages: list[dict], profile: Path) -> Path:
    """Use the native unit test and its audited bridge from this Cargo invocation."""
    libraries = [item for item in messages if item["reason"] == "compiler-artifact"
                 and item["target"]["kind"] == ["lib"]]
    tests = [item for item in libraries if item["target"]["name"] == "ito_profile"
             and item["profile"]["test"]]
    bridges = [item for item in libraries if item["target"]["name"] == "ito_lt_sys"]
    require(len(tests) == 1 and tests[0]["features"] == ["native"] and tests[0]["executable"]
            and Path(tests[0]["target"]["src_path"]) == ROOT / "crates/ito-profile/src/lib.rs",
            "expected a single native profile test")
    require(len(bridges) == 1 and bridges[0]["features"] == ["native"],
            "expected one native startup bridge")
    binary = Path(tests[0]["executable"]).resolve(strict=True)
    build = archive(messages, bridges[0]["package_id"])
    require(binary.parent == profile / "deps" and binary.name.startswith("ito_profile-")
            and build.is_relative_to(profile / "build"), "startup build outside plain profile")
    audit_compilation(build, "", messages)
    return binary


def suite_environment(suite: list[str]) -> dict:
    """Only the Linux UBSan profile suite embeds a second executable at compile time."""
    env = os.environ.copy()
    env.pop(START_TEST, None)
    if sys.platform != "linux" or env["ITO_LT_SANITIZER"] != "undefined" or "ito-profile" not in suite:
        return env

    plain = Path(env["CARGO_TARGET_DIR"]).with_name("plain")
    host = suite[suite.index("--target") + 1]
    profile = plain / host / ("release" if "--release" in suite else "debug")
    package = suite[:suite.index("ito-profile") + 1]
    report = subprocess.check_output([
        "cargo", "test", *package, "--lib", "--no-run", "--message-format=json-render-diagnostics",
    ], text=True, env=dict(env, CARGO_TARGET_DIR=str(plain), ITO_LT_SANITIZER=""))
    binary = startup_binary([json.loads(line) for line in report.splitlines()], profile)
    listing = subprocess.check_output([str(binary), "--list"], text=True).splitlines()
    for case in START_CASES:
        name = f"coordinator::tests::root::descriptors::{case}"
        require(listing.count(f"{name}: test") == 1, f"missing or duplicate startup test {name}")
        print(f"Linux UBSan uses a plain native child for {name}", flush=True)
    env[START_TEST] = str(binary)
    return env
