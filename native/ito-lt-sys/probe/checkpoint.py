"""Tie one killed writer's objects to one successor in a temporary trial.

The supervisor keeps three non-inheritable read-only descriptors from the
writer's initial pin barrier through successor exit. Device/inode pairs are comparable
only during that interval. The supervisor never sends a writable descriptor.
"""

import os
from contextlib import ExitStack, contextmanager
from dataclasses import dataclass
from pathlib import Path
from types import MappingProxyType
from typing import Mapping

from supervisor import custody, identity, locked, open_file, proof_line, read_byte, write_byte


TARGETS = ("payload.bin", "boundary.bin")
FAULTS = {"managed_corrupt": "payload.bin", "managed_boundary": "boundary.bin"}


@dataclass(frozen=True)
class Pinned:
    """Borrow the directory and files from pin() until the replacement exits."""

    directory: int
    files: Mapping[str, int]

    def damage(self, mode: str) -> None:
        """Change exactly one nonzero byte after wait() and before replacement."""
        name = FAULTS[mode]
        with ExitStack() as gate:
            gate.enter_context(locked(self.directory))
            fd = open_file(self.directory, name, write=True)
            gate.callback(os.close, fd)
            if identity(fd) != identity(self.files[name]):
                raise ValueError("replacement checkpoint object")
            original = read_byte(fd)
            if not original or original == b"\x00":
                raise ValueError("missing fixture byte")
            changed = bytes([original[0] ^ 0x80])
            if write_byte(fd, changed) != 1 or read_byte(self.files[name]) != changed:
                raise ValueError("fault injection failed")


@contextmanager
def pin(work: Path):
    with ExitStack() as opened:
        directory, files, objects = custody(opened, work / "output", TARGETS)
        with (work / "identities.txt").open("x", encoding="ascii") as proof:
            for item in objects:
                proof.write(proof_line(item) + "\n")
        yield Pinned(directory, MappingProxyType(files))
