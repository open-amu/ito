"""Require the directory flush test and its volume-specific receipt on Windows."""

import os
from pathlib import Path, PureWindowsPath
import platform
import re
import stat
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
TEST = "directory::tests::flush_after_creating_a_file_and_subdirectory"
MARKER = "ITO_DIRECTORY_FLUSH_OK"


def local_directory(parent):
    path = PureWindowsPath(parent)
    if not path.is_absolute() or not re.fullmatch("[A-Za-z]:", path.drive) or ".." in path.parts:
        return False
    # Windows can expand a short TEMP name during resolution. Check each
    # component for a redirect instead of requiring identical spellings.
    try:
        for part in (*reversed(path.parents), path):
            if Path(part).lstat().st_file_attributes & stat.FILE_ATTRIBUTE_REPARSE_POINT:
                return False
        resolved = Path(parent).resolve(strict=True)
        return PureWindowsPath(resolved).drive.lower() == path.drive.lower() and resolved.is_dir()
    except (OSError, RuntimeError):
        return False


def main(args):
    if len(args) != 2 or args[0] not in ("NTFS", "ReFS"):
        print("usage: tools/check.py windows-volume {NTFS|ReFS} DIRECTORY", file=sys.stderr)
        return 2
    volume, parent = args
    if sys.platform != "win32" or platform.machine().lower() not in ("amd64", "x86_64"):
        raise ValueError("the directory flush check requires Windows x64")
    if not local_directory(parent):
        raise ValueError("expected an existing absolute local drive directory")

    result = subprocess.run(
        ["cargo", "test", "--locked", "--target", "x86_64-pc-windows-msvc", "-p", "ito-winfs-sys",
         "--lib", "--", "--exact", TEST, "--show-output", "--test-threads=1", "--color=never",
         "--format=pretty"],
        cwd=ROOT, env={**os.environ, "ITO_FLUSH_PARENT": parent, "ITO_FLUSH_VOLUME": volume},
        stdout=subprocess.PIPE, encoding="utf-8",
    )
    if result.returncode:
        for reason in ("unexpected volume file system", "missing local volume identifier",
                       "volume acceptance requires a non-elevated process"):
            if reason in result.stdout:
                raise ValueError(reason)
        error = re.search(r"^Error: Os \{ code: (\d+),", result.stdout, re.MULTILINE)
        if error:
            raise ValueError(f"directory flush check failed with system error {error[1]}")
        raise ValueError(f"directory flush test failed with exit code {result.returncode}")
    lines = result.stdout.splitlines()
    if lines.count(f"test {TEST} ... ok") != 1:
        raise ValueError("the directory flush test did not pass exactly once")
    expected = f"{MARKER} {volume}"
    if [line for line in lines if MARKER in line] != [expected]:
        raise ValueError(f"expected one directory flush receipt for {volume}")
    print(expected)
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main(sys.argv[1:]))
    except (OSError, ValueError) as error:
        sys.exit(f"FAIL: {error}")
