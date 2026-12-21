"""Authenticate both Git checkouts against the index and the release lock.

A missing checkout must never resolve to the enclosing Git repository. An
untracked (even ignored) header can also change the compiler's search results.
"""

import json
import re
import subprocess
from dataclasses import dataclass
from pathlib import Path
from typing import Optional

ROOT = Path(__file__).resolve().parents[2]
BRIDGE = Path("native/ito-lt-sys")
CACHE = ROOT / "target/native-src"


def require(condition: bool, message: str) -> None:
    if not condition:
        raise ValueError(message)


def git(root: Path, *args: str) -> str:
    return subprocess.check_output(
        ["git", "--no-optional-locks", "-C", str(root), *args], text=True
    ).strip()


def unique_fields(pairs: list) -> dict:
    result = {}
    for field, value in pairs:
        require(field not in result, f"duplicate lock field: {field}")
        result[field] = value
    return result


def load(path: Path = ROOT / BRIDGE / "sources.lock") -> dict:
    pins = json.loads(path.read_text(encoding="utf-8"), object_pairs_hook=unique_fields)
    require(isinstance(pins, dict) and set(pins) == {"libtorrent", "try_signal", "boost"},
            "unexpected sources.lock structure")
    for name, fields in (
        ("libtorrent", {"url", "tag", "commit"}),
        ("try_signal", {"url", "commit"}),
        ("boost", {"url", "directory", "sha256", "tree_sha256"}),
    ):
        entry = pins[name]
        require(isinstance(entry, dict) and set(entry) == fields
                and all(isinstance(value, str) for value in entry.values()),
                f"invalid {name} pin")
        if name != "boost":
            require(entry["url"] == f"https://github.com/arvidn/{name}.git"
                    and re.fullmatch("[a-f0-9]{40}", entry["commit"]), f"invalid {name} source")
    require(re.fullmatch(r"v[0-9]+\.[0-9]+\.[0-9]+", pins["libtorrent"]["tag"]),
            "invalid libtorrent release")
    boost = pins["boost"]
    version = boost["directory"].removeprefix("boost_").replace("_", ".")
    require(re.fullmatch("boost_[0-9]+_[0-9]+_[0-9]+", boost["directory"])
            and boost["url"] == f"https://archives.boost.io/release/{version}/source/"
                                f"{boost['directory']}.tar.bz2"
            and all(re.fullmatch("[0-9a-f]{64}", boost[field])
                    for field in ("sha256", "tree_sha256")), "invalid boost source")
    return pins


@dataclass(frozen=True)
class Checkout:
    parent: Path
    relative: Path
    pin: dict

    @property
    def root(self) -> Path:
        return self.parent / self.relative

    def check_registration(self) -> None:
        name = self.relative.as_posix()
        entry = git(self.parent, "ls-files", "--stage", "--", name)
        require(entry == f"160000 {self.pin['commit']} 0\t{name}", f"wrong gitlink for {name}")
        for key, expected in (("path", name), ("url", self.pin["url"])):
            actual = git(self.parent, "config", "--file", ".gitmodules", "--get-all",
                         f"submodule.{name}.{key}")
            require(actual == expected, f"unexpected submodule {key} for {name}")

    def clean_revision(self) -> Optional[str]:
        """Only an absent or empty directory may be initialized as a new checkout."""
        require(self.root.resolve() == self.parent.resolve() / self.relative,
                f"unexpected symlink in {self.relative}")
        if not (self.root / ".git").exists():
            require(not self.root.exists() or not any(self.root.iterdir()),
                    f"nonempty checkout without git metadata in {self.relative}")
            return None

        # A child's checked-out HEAD can legitimately lag its new gitlink.
        # Ignoring that drift must not hide a staged change to the gitlink itself.
        require(not git(self.root, "diff", "--cached", "--ignore-submodules=none",
                        "--name-only", "HEAD") and
                not git(self.root, "status", "--porcelain", "--ignored",
                        "--untracked-files=all", "--ignore-submodules=all"),
                f"modified sources in {self.relative}")
        return git(self.root, "rev-parse", "HEAD")

    def verify(self) -> None:
        revision = self.clean_revision()
        require(revision is not None, f"{self.relative} not initialized, run tools/native/fetch.py")
        require(revision == self.pin["commit"], f"wrong revision for {self.relative}")


def checkouts(pins: dict, root: Path = ROOT) -> tuple[Checkout, Checkout]:
    library = Checkout(root, BRIDGE / "vendor/libtorrent", pins["libtorrent"])
    signal = Checkout(library.root, Path("deps/try_signal"), pins["try_signal"])
    return library, signal


def check_release(library: Checkout) -> None:
    header = library.root / "include/libtorrent/version.hpp"
    release = library.pin["tag"].removeprefix("v")
    require(f'#define LIBTORRENT_VERSION "{release}.0"' in header.read_text().splitlines(),
            "libtorrent header does not match locked release")
