"""The only network entry point for the native build. Never follow a moving tag."""

import argparse
import subprocess
import sys
from typing import Optional

import boost
from sources import CACHE, Checkout, check_release, checkouts, git, load


def update(checkout: Checkout, nested: Optional[Checkout] = None) -> None:
    """Follow a verified gitlink without forcing a checkout or resetting a branch."""
    revision = checkout.clean_revision()
    if revision == checkout.pin["commit"]:
        return
    if revision is not None:
        if nested is not None:
            # Check the old child before changing the parent that declares it.
            nested.clean_revision()
        # A shallow checkout by SHA can leave HEAD as the only reference.
        # Keep that commit reachable even when it contains private local work.
        if not git(checkout.root, "for-each-ref", "--count=1", "--contains=HEAD"):
            ref = f"refs/ito/native/{revision}"
            git(checkout.root, "update-ref", ref, revision, "0" * 40)
            print(f"Retained detached commit for {checkout.relative} under {ref}", file=sys.stderr)
    git(checkout.parent, "-c", "submodule.recurse=false", "submodule", "update",
        "--init", "--checkout", "--depth=1", "--", checkout.relative.as_posix())


def fetch(*, offline: bool) -> None:
    pins = load()
    library, signal = checkouts(pins)
    for checkout, nested in ((library, signal), (signal, None)):
        checkout.check_registration()
        if not offline:
            update(checkout, nested)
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
