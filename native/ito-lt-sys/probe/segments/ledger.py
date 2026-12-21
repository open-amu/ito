"""Two bounded scheduling hints. Neither bitmap grants possession or write access."""

from hashlib import sha256
import sqlite3

PIECES = 2048
WIDTH = PIECES // 8
ALL = (1 << PIECES) - 1
QUANTUM = 256


def count_bits(mask):
    return bin(mask).count("1")


def select(pending, foreground=None):
    """Always rehash foreground demand, even when it was checked on a prior run."""
    if pending < 0 or pending > ALL:
        raise ValueError("invalid pending map")
    chosen = 0
    if foreground is not None:
        if not 0 <= foreground < PIECES:
            raise ValueError("invalid demand")
        chosen = 1 << foreground
    remaining = pending & ~chosen
    while remaining and count_bits(chosen) < QUANTUM:
        first = remaining & -remaining
        chosen |= first
        remaining ^= first
    return chosen


def digest(context, serial, checked, pending):
    return sha256(context + serial.to_bytes(8, "big") + checked + pending).digest()


class Ledger:
    """A test-only WAL, independent of the engine database and its schema."""

    def __init__(self, path, context):
        self.db = sqlite3.connect(path)
        self.context = context
        if self.db.execute("PRAGMA journal_mode=WAL").fetchone() != ("wal",):
            raise RuntimeError("expected a WAL")
        self.db.execute("PRAGMA synchronous=FULL")
        self.db.execute("PRAGMA wal_autocheckpoint=0")
        self.db.execute(f"""
            CREATE TABLE IF NOT EXISTS hints(
                serial INTEGER PRIMARY KEY CHECK(serial > 0),
                checked BLOB NOT NULL CHECK(length(checked) = {WIDTH}),
                pending BLOB NOT NULL CHECK(length(pending) = {WIDTH}),
                digest BLOB NOT NULL CHECK(length(digest) = 32)
            ) STRICT
        """)

    def load(self, context):
        row = self.db.execute("SELECT * FROM hints ORDER BY serial DESC LIMIT 1").fetchone()
        if context != self.context:
            raise ValueError("selection or identity changed")
        if not row:
            return 0, 0, ALL
        serial, verified, pending, saved = row
        if digest(context, serial, verified, pending) != saved:
            raise ValueError("damaged hint")
        checked = int.from_bytes(verified, "big")
        remaining = int.from_bytes(pending, "big")
        if checked & remaining or count_bits(checked) > QUANTUM or not checked:
            raise ValueError("inconsistent hint")
        # checked describes the last owner only. No bit is imported into a picker.
        return serial, checked, remaining

    def record(self, segment):
        if not 0 < segment <= ALL or count_bits(segment) > QUANTUM:
            raise ValueError("segment exceeds budget")
        with self.db:
            serial, _, pending = self.load(self.context)
            serial += 1
            checked = segment.to_bytes(WIDTH, "big")
            remaining = (pending & ~segment).to_bytes(WIDTH, "big")
            self.db.execute("INSERT INTO hints VALUES (?,?,?,?)", (
                serial, checked, remaining, digest(self.context, serial, checked, remaining)))
            self.db.execute("DELETE FROM hints WHERE serial <= ?", (serial - 2,))
        return serial
