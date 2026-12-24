"""Keep temporary probes, both workspaces and native contracts on the selected mount."""

import os
from pathlib import Path
import subprocess
import tempfile

from bench.baseline.preflight import VOLUME
from bench.baseline.volumes import image, info, verify


def suites(root, work):
    environment = dict(os.environ, TMPDIR=str(work), TMP=str(work), TEMP=str(work))
    if os.stat(work).st_dev == os.stat(root).st_dev:
        raise ValueError("test directory must be on the selected mount")
    for arguments in ([], ["native"]):
        subprocess.run(["./tools/check.sh", *arguments], cwd=root, env=environment, check=True)


def probe(binary, kind, mount, metadata):
    verify(kind, metadata)
    with tempfile.TemporaryDirectory(dir=mount) as folder:
        if kind in ("fat32", "exfat"):
            subprocess.run([binary, "unsupported", folder], check=True)
            if os.listdir(folder):
                raise ValueError("unsupported volume modified")
            return
        with tempfile.TemporaryDirectory(dir=mount) as records:
            record = Path(records) / "manifest"
            for step in ("first", "again"):
                subprocess.run([binary, step, folder, record, metadata["VolumeUUID"].lower()],
                               check=True, stderr=subprocess.DEVNULL)


def run(root, *, images_only=False):
    """The diagnostic subset on the host disk never substitutes for the prepared APFS volume."""
    subprocess.run(["cargo", "build", "--locked", "--manifest-path", "tests/Cargo.toml",
                    "--bin", "remount_probe"], cwd=root, check=True,
                   env=dict(os.environ, CARGO_TARGET_DIR=str(root / "tests/target")))
    binary = root / "tests/target/debug/remount_probe"
    if not images_only:
        if not os.path.ismount(VOLUME) or VOLUME.is_symlink():
            raise ValueError("missing benchmark volume")
        properties = info(VOLUME)
        if (not properties["GlobalPermissionsEnabled"] or properties["FilesystemName"] != "APFS"
                or not properties["Internal"] or properties["VolumeName"] != "ItoBench"):
            raise ValueError("wrong benchmark volume")
        with tempfile.TemporaryDirectory(dir=VOLUME) as work:
            suites(root, work)
    for kind in ("exfat", "fat32", "case", "journaled"):
        with image(Path("/private/tmp") if images_only else VOLUME, kind) as mount:
            probe(binary, kind, mount, info(mount))
            if not images_only and kind in ("case", "journaled"):
                with tempfile.TemporaryDirectory(dir=mount) as work:
                    suites(root, work)
        print(f"PASS: {kind} registration and cleanup", flush=True)
