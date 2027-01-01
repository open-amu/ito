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
                                "tests/faults/lost_writer/", "tests/faults/offline/", "tests/faults/profile/",
                                "tests/faults/keychain/", "tests/faults/wan/"))
            or path in {"tests/contracts/libtorrent.rs", "tests/contracts/libtorrent_peer.rs",
                        "tests/faults/checkpoint.rs", "tests/faults/lost_writer.rs",
                        "tests/faults/network/physical.rs", "tests/faults/offline.rs", "tests/faults/profile.rs",
                        "tests/faults/restart/peer.rs", "tests/faults/keychain.rs", "tests/faults/wan.rs"}
            or source.name in {"Cargo.toml", "Cargo.lock", "rust-toolchain.toml",
                               ".gitmodules", ".gitattributes"}
            or path.startswith("tools/native/") or path in CHECK_ENTRIES
            # The mobile engine reuses the NDK selection and disposable simulator.
            or path in {"tools/network/platforms.py", "tools/network/store_ios.py"}
            or path in {"tools/ci/remount.sh", "tools/ci/loop_detach.py"})


def affects_platform(path: str) -> bool:
    """Inputs of the per-target network, TLS and system store archives and their fixtures."""
    # The adapters depend only on these workspace crates and the shared limits.
    return (path.startswith(("adapters/ito-tracker/", "adapters/ito-credentials/", "adapters/ito-wintrust-sys/",
                             "adapters/ito-network-sys/",
                             "crates/ito-domain/", "crates/ito-ports/", "limits/",
                             "tools/network/platforms.py", "tools/network/store_",
                             ".cargo/", ".github/"))
            or path in CHECK_ENTRIES or path in {"Cargo.toml", "Cargo.lock", "rust-toolchain.toml"})


def affects_windows(path: str) -> bool:
    """MSVC also runs the managed file contracts and their Windows fixtures."""
    return (affects_native(path) or affects_platform(path)
            or path in {"tests/platform/windows.rs", "tests/platform/roots.rs"}
            or path.startswith(("adapters/ito-winfs-sys/", "tests/platform/windows/",
                                "tests/platform/roots/", "tools/windows/")))


SCOPES = {"native": affects_native, "platform": affects_platform, "windows": affects_windows}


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
