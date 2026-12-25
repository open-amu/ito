"""Reject ignored Rust tests on merge candidates while allowing a reproduction commit."""

import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def ignored_tests(manifest: Path, selection=("--workspace",)) -> list[str]:
    """Ask libtest after macro expansion and cfg selection on each CI platform."""
    listing = subprocess.run(
        ["cargo", "test", *selection, "--locked", "--manifest-path", str(manifest),
         "--", "--ignored", "--list"],
        cwd=ROOT, check=True, stdout=subprocess.PIPE, encoding="utf-8",
    )
    return [line for line in listing.stdout.splitlines() if line.endswith(": test")]


def main() -> int:
    failed = False
    for path in ("Cargo.toml", "tests/Cargo.toml"):
        for test in ignored_tests(ROOT / path):
            print(f"FAIL Q4 {path}: ignored {test}", file=sys.stderr)
            failed = True
    if not failed:
        print("PASS: no ignored Rust tests on this platform")
    return int(failed)


if __name__ == "__main__":
    sys.exit(main())
