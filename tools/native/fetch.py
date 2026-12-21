"""The only network entry point for the native build. Never follow a moving tag."""

import argparse
import subprocess
import sys

import boost
from sources import CACHE, check_release, checkouts, git, load


def fetch(*, offline: bool) -> None:
    pins = load()
    library, signal = checkouts(pins)
    for checkout in (library, signal):
        checkout.check_registration()
        if not offline and not (checkout.root / ".git").exists():
            git(checkout.parent, "-c", "submodule.recurse=false", "submodule", "update",
                "--init", "--checkout", "--depth=1", "--", checkout.relative.as_posix())
        checkout.verify()
    check_release(library)
    boost.prepare(**pins["boost"], cache=CACHE, offline=offline)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--offline", action="store_true",
                        help="require populated submodules and use only the cached archive")
    try:
        fetch(offline=parser.parse_args().offline)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        sys.exit(f"FAIL: {error}")
    print("PASS: pinned native sources ready")
