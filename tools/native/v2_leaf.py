"""Keep one private SHA-256 leaf in each Linux consumer, with no Rust archive in Cargo's native inputs."""

import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys

from sources import ROOT, require

SYMBOL = "ito_native_v2_leaf"
EXAMPLE = "v2_leaf"
FEATURE = "leaf-fixture"


def check_owner(symbols, crate):
    """Count even a weak or local second definition. Only the named Rust crate may define the entry."""
    definitions = [line for line in symbols.splitlines() if line.endswith(" " + SYMBOL)]
    require(len(definitions) == 1, "missing or duplicate leaf implementation")
    pattern = rf".+:{re.escape(crate)}[-.][^:]+\.rcgu\.o:[0-9a-fA-F]+ T {SYMBOL}"
    require(re.fullmatch(pattern, definitions[0]), "unexpected leaf symbol owner")


def archive_owner(path, crate):
    # GNU nm also reports empty Rust metadata members on stderr.
    result = subprocess.run(["nm", "-A", "--defined-only", str(path)], capture_output=True,
                            text=True, check=True, env={**os.environ, "LC_ALL": "C"})
    check_owner(result.stdout, crate)


def check_image(symbols, dynamic, required):
    names = [line for line in symbols.splitlines() if line.endswith(" " + SYMBOL)]
    require(len(names) <= 1 and (not required or names), "missing or duplicate linked leaf")
    require(not names or re.fullmatch(rf"[0-9a-fA-F]+ [Tt] {SYMBOL}", names[0]),
            "unresolved or substituted leaf")
    require(not any(line.endswith(" " + SYMBOL) for line in dynamic.splitlines()),
            "private leaf exported")


def check_dependency(messages):
    require(any(m["reason"] == "compiler-artifact"
                and m["package_id"].endswith("#sha2@0.11.3") for m in messages),
            "missing pinned Linux SHA-256 dependency")


def standalone_artifact(messages):
    products = [m for m in messages if m["reason"] == "compiler-artifact"
                and m["target"]["name"] == EXAMPLE and m["target"]["crate_types"] == ["staticlib"]]
    require(len(products) == 1, "missing or duplicate leaf example")
    require(products[0].get("features") == [FEATURE], "unexpected leaf example features")
    return products[0]


def stage(build):
    """Only standalone C++ consumers need a staticlib. They run after Cargo releases its lock."""
    require(sys.platform == "linux", "unexpected standalone leaf target")
    target = build / "v2-leaf"
    # CMake owns the build slot. Its make jobserver descriptors do not
    # survive the Python subprocess boundary. Keep this build in one slot.
    env = {k: v for k, v in os.environ.items() if k not in ("MAKEFLAGS", "MFLAGS", "CARGO_MAKEFLAGS")}
    version = subprocess.check_output(["rustc", "-vV"], env=env, text=True)
    host = next(line.split()[1] for line in version.splitlines() if line.startswith("host: "))
    report = subprocess.check_output(
        ["cargo", "build", "-j1", "--locked", "--offline", "--release", "--no-default-features",
         "-p", "ito-lt-sys", "--features", FEATURE, "--example", EXAMPLE, "--target", host,
         "--target-dir", str(target), "--message-format=json-render-diagnostics"], cwd=ROOT, env=env, text=True)
    messages = [json.loads(line) for line in report.splitlines()]
    check_dependency(messages)
    artifact = standalone_artifact(messages)
    outputs = [Path(p).resolve(strict=True) for p in artifact["filenames"] if p.endswith(".a")]
    directory = (target / host / "release/examples").resolve(strict=True)
    require(len(outputs) == 1 and outputs[0].is_relative_to(directory), "ambiguous leaf archive")
    archive_owner(outputs[0], EXAMPLE)
    destination = build / "libv2_leaf.a"
    temporary = destination.with_suffix(".tmp")
    shutil.copyfile(outputs[0], temporary)
    temporary.replace(destination)


if __name__ == "__main__":
    stage(Path(sys.argv[1]).resolve(strict=True))
