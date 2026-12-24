"""Prepare an offline Linux release bundle with the native ABI and link audits."""

import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

from . import bundle, provenance
from .scenario import require
from ..throughput.fixtures import prepare_fixture

ROOT = Path(__file__).resolve().parents[3]


def clean_revision():
    def git(*args):
        return subprocess.check_output(["git", "-C", str(ROOT), *args], text=True).strip()

    require(not git("status", "--porcelain", "--untracked-files=all", "--ignore-submodules=none"))
    return git("rev-parse", "--verify", "HEAD")


def artifacts():
    # Load tools/native/check.py only on the build host.
    sys.path.insert(0, str(ROOT / "tools/native"))
    from check import capture, contract_artifacts, prepare, run
    from compilation import audit

    # Match baseline.programs.prepare before invoking the independent ELF audit.
    for name in ("RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER"):
        os.environ.pop(name, None)
    os.environ["RUSTUP_AUTO_INSTALL"] = "0"
    host = prepare(release=True, sanitizer="")
    flags = ["--locked", "--offline", "--target", host, "--manifest-path", "tests/Cargo.toml",
             "--no-default-features", "--features", "native", "--no-run",
             "--message-format=json-render-diagnostics"]

    def build_target(kind, name, *options):
        report = capture("cargo", kind, *flags, *options, "--" + kind, name)
        messages = [json.loads(line) for line in report.splitlines()]
        binary, build = contract_artifacts(messages, name, kind=kind)
        if kind == "bench":
            run("cmake", "--build", str(build), "--target", name.replace("network_", "probe_"),
                "--parallel", os.environ["CARGO_BUILD_JOBS"])
        audit(build, "", messages)
        return binary, build

    bench, build = build_target("bench", "network_throughput")
    playback, comparison = build_target("bench", "network_playback")
    peer, other = build_target("test", "libtorrent_peer", "--release")
    require(other == comparison == build)
    source = (build / "probe/throughput/probe_throughput").resolve(strict=True)
    reference = (build / "probe/playback/probe_playback").resolve(strict=True)
    programs = dict(probe_throughput=source, network_throughput=bench, libtorrent_peer=peer,
                    probe_playback=reference, network_playback=playback)
    return programs, build / "CMakeCache.txt"


def stage(directory):
    require(sys.platform == "linux" and Path.cwd() == ROOT)
    revision = clean_revision()
    programs, cache = artifacts()
    require(clean_revision() == revision)
    record = provenance.inventory(ROOT, revision, cache, programs)
    directory.mkdir(mode=0o700)
    root = directory / "ito"
    root.mkdir()
    (root / "tests").mkdir()
    (root / "build.json").write_text(json.dumps(record, sort_keys=True), encoding="ascii")
    for name in bundle.PROGRAMS:
        shutil.copyfile(programs[name], root / name)
        (root / name).chmod(0o755)
    for name in bundle.SCRIPTS:
        (root / name).parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(ROOT / name, root / name)
    for width, length in bundle.FIXTURES:
        source, _ = prepare_fixture(root / "probe_throughput", ROOT / "target/baseline/fixtures", width, length)
        slot = root / "fixtures" / source.parent.name
        slot.mkdir(parents=True)
        for name in ("sample.torrent", "digests"):
            shutil.copyfile(source.parent / name, slot / name)
    root.chmod(0o755)
    for name in bundle.DIRECTORIES:
        (root / name).chmod(0o755)
    for name in bundle.NAMES - set(bundle.PROGRAMS):
        (root / name).chmod(0o644)
    index = root / "manifest.json"
    index.touch()
    index.chmod(0o644)
    index.write_bytes(bundle.manifest(revision, bundle.inventory(root)))
    files = bundle.verify(root, revision)
    require(all(files[key] == value["sha256"] for key, value in record["programs"].items()))
    print(revision)
