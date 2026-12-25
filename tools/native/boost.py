"""Prepare Boost headers atomically and verify both cache layers without a network."""

import hashlib
import re
import shutil
import stat
import subprocess
import tarfile
import tempfile
from pathlib import Path
from typing import Optional
from urllib.parse import urlsplit


def _directory(path: Path) -> bool:
    # lstat reports a junction as a directory on Windows. Never traverse
    # an alias, even when its target contains the exact pinned bytes.
    metadata = path.lstat()
    if getattr(metadata, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT:
        raise ValueError("unexpected reparse point in boost cache")
    return stat.S_ISDIR(metadata.st_mode)


def _archive(directory: str, cache: Path) -> Path:
    if not re.fullmatch(r"boost_[0-9]+_[0-9]+_[0-9]+", directory):
        raise ValueError("invalid boost directory")
    if cache.is_symlink() or (cache.exists() and not _directory(cache)):
        raise ValueError("unexpected link to boost cache")
    return cache / f"{directory}.tar.bz2"


def _file_hash(path: Path) -> bytes:
    metadata = path.lstat()
    if not stat.S_ISREG(metadata.st_mode) or metadata.st_nlink != 1:
        raise ValueError("expected a regular file without aliases in boost cache")
    digest = hashlib.sha256()
    with path.open("rb") as source:
        for block in iter(lambda: source.read(1024 * 1024), b""):
            digest.update(block)
    return digest.digest()


def tree_digest(root: Path) -> str:
    """Hash sorted relative names, types and file digests independent of timestamps."""
    digest = hashlib.sha256()

    def visit(directory: Path) -> None:
        # WindowsPath folds case for comparisons. The release lock uses
        # the original Unicode spelling on all hosts.
        for child in sorted(directory.iterdir(), key=lambda entry: entry.name):
            name = child.relative_to(root).as_posix().encode("utf-8")
            digest.update(name + b"\0")
            if _directory(child):
                digest.update(b"D")
                visit(child)
            else:
                digest.update(b"F" + _file_hash(child))

    if not _directory(root):
        raise ValueError("expected boost directory")
    visit(root)
    return digest.hexdigest()


def _verify_archive(archive: Path, sha256: str) -> None:
    if _file_hash(archive).hex() != sha256:
        raise ValueError("boost archive checksum mismatch")


def _verify_tree(root: Path, expected: str) -> Path:
    if tree_digest(root) != expected:
        raise ValueError("boost header tree checksum mismatch")
    return root


def verify(sha256: str, tree_sha256: str, directory: str, cache: Path) -> Path:
    """Return a verified include root without fetching, unpacking or repairing anything."""
    _verify_archive(_archive(directory, cache), sha256)
    return _verify_tree(cache / directory, tree_sha256)


def _download(url: str, sha256: str, archive: Path) -> None:
    # Keep partial downloads outside the reusable cache entry, even on interruption.
    with tempfile.TemporaryDirectory(dir=archive.parent) as stage:
        pending = Path(stage) / archive.name
        try:
            subprocess.run([
                "curl", "--disable", "--fail", "--silent", "--show-error", "--location",
                "--proto", "=https", "--proto-redir", "=https", "--retry", "3",
                "--connect-timeout", "30", "--max-time", "900", "--output", str(pending),
                "--", url,
            ], check=True)
        except subprocess.CalledProcessError as error:
            raise OSError("boost download failed") from error
        _verify_archive(pending, sha256)
        pending.replace(archive)


def _unpack(archive: Path, staging: Path) -> None:
    # Never delegate path handling or restoration of permissions and links to tar.
    with tarfile.open(archive, "r:bz2") as bundle:
        for member in bundle:
            # Long directory names in the official release may retain the final slash.
            name = member.name.removesuffix("/") if member.isdir() else member.name
            parts = name.split("/")
            if (parts[0] != staging.name or "\\" in member.name
                    or any(part in ("", ".", "..") for part in parts)):
                raise ValueError("invalid path in boost archive")
            if len(parts) == 1 or parts[1] not in {"boost", "LICENSE_1_0.txt"}:
                continue
            if member.isdir():
                continue
            if not member.isfile():
                raise ValueError("unexpected link or special file in boost archive")
            target = staging.joinpath(*parts[1:])
            target.parent.mkdir(parents=True, exist_ok=True)
            with bundle.extractfile(member) as source, target.open("xb") as output:
                shutil.copyfileobj(source, output)
    if not (staging / "boost/version.hpp").is_file() or not (staging / "LICENSE_1_0.txt").is_file():
        raise ValueError("incomplete boost archive")


def prepare(url: str, sha256: str, directory: str, cache: Path, *,
            offline: bool, tree_sha256: Optional[str] = None) -> Path:
    """Cache the locked archive and publish headers only after complete extraction.

    Omit tree_sha256 only to derive a new pin from a freshly unpacked release.
    A bad existing cache is reported so an offline build never silently repairs it.
    """
    archive = _archive(directory, cache)
    parsed = urlsplit(url)
    if parsed.scheme != "https" or parsed.path.rsplit("/", 1)[-1] != archive.name:
        raise ValueError("invalid boost release url")
    if archive.is_symlink() or archive.exists():
        _verify_archive(archive, sha256)
    elif offline:
        raise ValueError("boost archive unavailable offline")
    else:
        cache.mkdir(parents=True, exist_ok=True)
        _download(url, sha256, archive)

    root = cache / directory
    if root.is_symlink() or root.exists():
        if tree_sha256 is None:
            raise ValueError("existing boost headers require a tree checksum")
        return _verify_tree(root, tree_sha256)

    with tempfile.TemporaryDirectory(dir=cache) as stage:
        staging = Path(stage) / directory
        try:
            _unpack(archive, staging)
        except (tarfile.TarError, EOFError) as error:
            raise ValueError("invalid boost archive") from error
        if tree_sha256 is not None:
            _verify_tree(staging, tree_sha256)
        staging.rename(root)
    return root
