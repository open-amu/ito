"""Finish all builds and fixture generation before admitting the first timed process."""

from contextlib import contextmanager, ExitStack
from dataclasses import dataclass
import json
import os
from pathlib import Path
import subprocess
import sys

from bench.baseline import checkout, manifest


@dataclass(frozen=True)
class Program:
    root: Path
    binaries: dict

    def get(self, name):
        return self.binaries[name]


def prepare(tree, commit, names):
    # Use the orchestrator from the current checkout even when measuring an
    # earlier revision, but use the measured tree's own native audit tools.
    script = Path(__file__).with_name("build.py").resolve()
    environment = dict(os.environ, PYTHONPATH=str(script.parents[2]))
    for key in ("RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER"):
        environment.pop(key, None)
    subprocess.run([sys.executable, "-B", script, commit, *sorted(names)],
                   cwd=tree, env=environment, check=True)
    result = json.loads((tree / "target/products.json").read_text())
    binaries = {}
    for name, relative in result["paths"].items():
        path = (tree / relative).resolve(strict=True)
        if not path.is_relative_to(tree / "target"):
            raise ValueError("binary outside build directory")
        if manifest.digest(path) != result["build"]["programs"][name]["sha256"]:
            raise ValueError("executable changed")
        binaries[name] = path
    return result["build"], Program(tree, binaries)


@contextmanager
def builds(root, commits, groups):
    with ExitStack() as stack:
        inventory, programs = [], []
        for commit in commits:
            tree = stack.enter_context(checkout.detached(root, commit))
            item, program = prepare(tree, commit, {group.bench for group in groups})
            inventory.append(item)
            programs.append(program)
        yield inventory, programs


def prepare_inputs(program, groups, directory):
    from bench.network.throughput.fixtures import prepare_fixture
    for group in groups:
        if group.bench in ("throughput", "contention"):
            lengths = {group.length}
            if group.bench == "throughput" and group.name != "calibration":
                lengths.add(group.source_probe().length)
            for length in sorted(lengths):
                prepare_fixture(program.get("probe_throughput"), directory, group.width, length)
