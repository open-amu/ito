"""Tie one killed writer's objects to one successor in a temporary trial.

The supervisor keeps three non-inheritable read-only descriptors from the
writer's initial pin barrier through successor exit. Device/inode pairs are comparable
only during that interval. The supervisor never sends a writable descriptor.
"""

import fcntl
import os
import stat
from contextlib import ExitStack, contextmanager
from dataclasses import dataclass
from pathlib import Path
from types import MappingProxyType
from typing import Mapping


TARGETS = ("payload.bin", "boundary.bin")
FAULTS = {"managed_corrupt": "payload.bin", "managed_boundary": "boundary.bin"}


def file_status(descriptor: int) -> os.stat_result:
    item = os.fstat(descriptor)
    if not stat.S_ISREG(item.st_mode) or item.st_nlink != 1:
        raise ValueError("unexpected checkpoint object")
    return item


@dataclass(frozen=True)
class Pinned:
    """Borrow the directory and files from pin() until the replacement exits."""

    directory: int
    files: Mapping[str, int]

    def damage(self, mode: str) -> None:
        """Change exactly one nonzero byte after wait() and before replacement."""
        name = FAULTS[mode]
        with ExitStack() as gate:
            fcntl.flock(self.directory, fcntl.LOCK_EX | fcntl.LOCK_NB)
            gate.callback(fcntl.flock, self.directory, fcntl.LOCK_UN)
            flags = os.O_RDWR | os.O_NOFOLLOW | os.O_NONBLOCK
            fd = os.open(name, flags, dir_fd=self.directory)
            gate.callback(os.close, fd)
            if not os.path.samestat(file_status(fd), file_status(self.files[name])):
                raise ValueError("replacement checkpoint object")
            original = os.pread(fd, 1, 0)
            if not original or original == b"\x00":
                raise ValueError("missing fixture byte")
            changed = bytes([original[0] ^ 0x80])
            if os.pwrite(fd, changed, 0) != 1 or os.pread(self.files[name], 1, 0) != changed:
                raise ValueError("fault injection failed")


@contextmanager
def pin(work: Path):
    with ExitStack() as opened:
        flags = os.O_RDONLY | os.O_NOFOLLOW
        directory = os.open(work / "output", flags | os.O_DIRECTORY)
        opened.callback(os.close, directory)
        files = {}
        for name in TARGETS:
            fd = os.open(name, flags | os.O_NONBLOCK, dir_fd=directory)
            opened.callback(os.close, fd)
            files[name] = fd
        objects = [os.fstat(directory), *(file_status(fd) for fd in files.values())]
        with (work / "identities.txt").open("x", encoding="ascii") as proof:
            for item in objects:
                proof.write(f"{item.st_dev} {item.st_ino}\n")
        yield Pinned(directory, MappingProxyType(files))
