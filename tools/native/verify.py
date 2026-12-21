"""Read-only preflight for the native build, without submodule updates or downloads."""

import subprocess
import sys

import boost
from sources import CACHE, check_release, checkouts, load


def verify() -> None:
    pins = load()
    library, signal = checkouts(pins)
    for checkout in (library, signal):
        checkout.check_registration()
        checkout.verify()
    check_release(library)
    archive = pins["boost"]
    boost.verify(archive["sha256"], archive["tree_sha256"], archive["directory"], CACHE)
    print(f"PASS: libtorrent {library.pin['tag']} @ {library.pin['commit']}, "
          f"try_signal @ {signal.pin['commit']}, {archive['directory']}")


if __name__ == "__main__":
    try:
        verify()
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        sys.exit(f"FAIL: {error}")
