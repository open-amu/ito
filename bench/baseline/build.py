"""Run in the detached checkout so compilation, provenance and linkage use its own pins."""

import json
import os
from pathlib import Path
import subprocess
import sys

from bench.baseline import manifest

ROOT = Path.cwd()
sys.path.insert(0, str(ROOT / "tools/native"))
from check import contract_artifacts, prepare
from compilation import audit
from linkage import check_linkage, inspect

BENCHES = {"throughput", "playback", "recheck", "control", "seeding", "isolation", "contention"}
PROBES = {"throughput": {"throughput"}, "playback": {"throughput", "playback"},
          "recheck": set(), "control": set(), "seeding": {"throughput"},
          "isolation": {"throughput"}, "contention": {"throughput"}}


def product(path, peer, *, offline=False):
    libraries = check_linkage("darwin", inspect("otool", "-L", str(path)),
                              inspect("nm", "-C", str(path)), peer=peer,
                              benchmark=not (peer or offline),
                              **({"offline_benchmark": True} if offline else {}))
    return {"sha256": manifest.digest(path), "libraries": sorted(Path(p).name for p in libraries),
            "provenance": True}


def compile_all(commit, names):
    if not names or not names <= BENCHES:
        raise ValueError("invalid benchmark set")
    host = prepare(release=True, sanitizer="")
    targets = ["network_" + name for name in sorted(names)]
    options = ["--locked", "--offline", "--manifest-path", "tests/Cargo.toml", "--target",
               host, "--no-default-features", "--features", "native"]
    for target in targets:
        options.extend(["--bench", target])
    subprocess.run(["cargo", "clippy", *options, "--release", "--", "-D", "warnings"], check=True)
    result = subprocess.check_output(["cargo", "bench", *options, "--no-run",
                                      "--message-format=json-render-diagnostics"], text=True)
    messages = [json.loads(line) for line in result.splitlines()]
    paths = {}
    builds = set()
    for target in targets:
        paths[target], build = contract_artifacts(messages, target, kind="bench")
        builds.add(build)
    if len(builds) != 1:
        raise ValueError("mixed native builds")
    build, = builds
    for name in sorted(set().union(*(PROBES[name] for name in names))):
        target = "probe_" + name
        subprocess.run(["cmake", "--build", str(build), "--target", target, "--parallel",
                        os.environ["CARGO_BUILD_JOBS"]], check=True)
        paths[target] = (build / "probe" / name / target).resolve(strict=True)
    audit(build, "", messages)
    offline = {"network_control", "network_recheck"}
    entries = {key: product(path, key.startswith("probe_"), offline=key in offline)
               for key, path in paths.items()}
    inventory = manifest.build(ROOT, commit, build / "CMakeCache.txt", entries)
    return {"build": inventory, "paths": {key: str(path.relative_to(ROOT)) for key, path in paths.items()}}


if __name__ == "__main__":
    data = compile_all(sys.argv[1], set(sys.argv[2:]))
    (ROOT / "target/products.json").write_text(json.dumps(data))
