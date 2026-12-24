"""Attach only newly created sparse images and never recurse into a live mount."""

from contextlib import contextmanager
import os
from pathlib import Path
import plistlib
import subprocess
import tempfile

FORMATS = {"case": ("Case-sensitive APFS", "apfs", "64g"),
           "full": ("APFS", "apfs", "128m"),
           "journaled": ("Journaled HFS+", "hfs", "8g"),
           "exfat": ("ExFAT", "exfat", "1g"), "fat32": ("MS-DOS FAT32", "msdos", "1g")}


def info(mount):
    return plistlib.loads(subprocess.check_output(
        ["diskutil", "info", "-plist", mount], stderr=subprocess.DEVNULL))


def verify(kind, properties):
    if properties["FilesystemType"] != FORMATS[kind][1]:
        raise ValueError("unexpected image filesystem")
    if kind in ("case", "journaled", "full") and not properties["GlobalPermissionsEnabled"]:
        raise ValueError("volume ignores ownership")
    if kind == "case" and "case-sensitive" not in properties["FilesystemName"].lower():
        raise ValueError("case sensitivity not confirmed")
    if kind == "journaled" and properties["FilesystemName"] != "Journaled HFS+":
        raise ValueError("journaling not confirmed")


@contextmanager
def image(parent, kind):
    filesystem, _, size = FORMATS[kind]
    work = Path(tempfile.mkdtemp(prefix="ito-volume-", dir=parent)).resolve()
    disk = work / "fixture.sparseimage"
    mount = work / "mount"
    mount.mkdir()
    try:
        subprocess.run(["hdiutil", "create", "-quiet", "-size", size, "-fs", filesystem,
                        "-type", "SPARSE", "-volname", "ItoCase", disk], check=True)
        subprocess.run(["hdiutil", "attach", "-quiet", "-owners", "on", "-nobrowse",
                        "-mountpoint", mount, disk], check=True)
        if not os.path.ismount(mount):
            raise ValueError("image not mounted")
        yield mount
    finally:
        if os.path.ismount(mount):
            subprocess.run(["hdiutil", "detach", "-quiet", mount], check=True)
        if os.path.ismount(mount):
            raise ValueError("image still mounted")
        disk.unlink(missing_ok=True)
        if mount.exists():
            mount.rmdir()
        work.rmdir()
