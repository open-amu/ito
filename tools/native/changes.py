"""Skip native builds only when the complete tree diff cannot change their inputs."""

import argparse
from pathlib import PurePosixPath
import subprocess


def affects_native(path: str) -> bool:
    source = PurePosixPath(path)
    return (source.parts[0] in {"native", "drivers", "limits", "crates", "adapters", ".cargo", ".github"}
            or path.startswith(("bench/network/", "tests/src/", "tests/contracts/libtorrent/",
                                "tests/contracts/libtorrent_peer/", "tests/faults/checkpoint/"))
            or path in {"tests/contracts/libtorrent.rs", "tests/contracts/libtorrent_peer.rs",
                        "tests/faults/checkpoint.rs"}
            or source.name in {"Cargo.toml", "Cargo.lock", "rust-toolchain.toml",
                               ".gitmodules", ".gitattributes"}
            or path.startswith("tools/native/") or path == "tools/check.sh")


def changed(base: str) -> bool:
    # Include both names of a move and the gitlink itself, even if the
    # submodule has never been initialized on this runner.
    result = subprocess.check_output([
        "git", "diff", "--no-renames", "--ignore-submodules=none", "--name-only",
        "-z", base, "HEAD", "--",
    ])
    return any(affects_native(name.decode("utf-8", "surrogateescape"))
               for name in result.split(b"\0") if name)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("base")
    print("true" if changed(parser.parse_args().base) else "false")
