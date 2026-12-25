"""Skip CI work only when the complete tree diff cannot change its inputs."""

import argparse
from pathlib import PurePosixPath
import subprocess

CHECK_ENTRIES = {"tools/check.sh", "tools/check.py"}


def affects_native(path: str) -> bool:
    source = PurePosixPath(path)
    return (source.parts[0] in {"native", "drivers", "limits", "crates", "adapters", ".cargo", ".github"}
            or path.startswith(("bench/network/", "tests/src/", "tests/contracts/libtorrent/",
                                "tests/contracts/libtorrent_peer/", "tests/faults/checkpoint/",
                                "tests/faults/lost_writer/", "tests/faults/offline/",
                                "tests/faults/keychain/", "tests/faults/wan/"))
            or path in {"tests/contracts/libtorrent.rs", "tests/contracts/libtorrent_peer.rs",
                        "tests/faults/checkpoint.rs", "tests/faults/lost_writer.rs",
                        "tests/faults/network/physical.rs", "tests/faults/offline.rs",
                        "tests/faults/restart/peer.rs", "tests/faults/keychain.rs", "tests/faults/wan.rs"}
            or source.name in {"Cargo.toml", "Cargo.lock", "rust-toolchain.toml",
                               ".gitmodules", ".gitattributes"}
            or path.startswith("tools/native/") or path in CHECK_ENTRIES or path == "tools/ci/remount.sh")


def affects_platform(path: str) -> bool:
    """Inputs of the per-target TLS and system store archives and their fixtures."""
    # The adapters depend only on these workspace crates and the shared limits.
    return (path.startswith(("adapters/ito-tracker/", "adapters/ito-credentials/", "adapters/ito-wintrust-sys/",
                             "crates/ito-domain/", "crates/ito-ports/", "limits/",
                             "tools/network/platforms.py", "tools/network/store_",
                             ".cargo/", ".github/"))
            or path in CHECK_ENTRIES or path in {"Cargo.toml", "Cargo.lock", "rust-toolchain.toml"})


SCOPES = {"native": affects_native, "platform": affects_platform}


def changed(base: str, scope: str = "native") -> bool:
    affects = SCOPES[scope]
    # Include both names of a move and the gitlink itself, even if the
    # submodule has never been initialized on this runner.
    result = subprocess.check_output([
        "git", "diff", "--no-renames", "--ignore-submodules=none", "--name-only",
        "-z", base, "HEAD", "--",
    ])
    return any(affects(name.decode("utf-8", "surrogateescape"))
               for name in result.split(b"\0") if name)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--scope", choices=sorted(SCOPES), default="native")
    parser.add_argument("base")
    args = parser.parse_args()
    print("true" if changed(args.base, args.scope) else "false")
