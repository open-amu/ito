"""Check SQLite migrations against the append-only migrations.sha256 manifest.

From adapters/ito-sqlite, append the output of shasum -a 256 migrations/NNN_name.sql
for the new LF-terminated script. Keep existing rows unchanged.
"""

import hashlib
import sys
from pathlib import Path


def check_migrations(crate: Path) -> int:
    manifest = crate / "migrations.sha256"
    entries = manifest.read_text(encoding="utf-8").splitlines()
    if not entries:
        raise ValueError(f"{manifest} is empty")

    remaining = {
        path.relative_to(crate).as_posix(): path
        for path in (crate / "migrations").rglob("*.sql")
    }
    for number, entry in enumerate(entries, start=1):
        expected, _, name = entry.partition("  ")
        if not name.startswith(f"migrations/{number:03}_"):
            raise ValueError(f"{manifest}:{number}: expected migration {number:03}_*.sql")
        path = remaining.pop(name, None)
        if path is None:
            raise ValueError(f"{name}: missing or renamed migration")
        if path.is_symlink() or not path.is_file():
            raise ValueError(f"{name}: expected a regular file")
        # Match schema::check_objects on checkouts with Windows line endings.
        sql = path.read_bytes().replace(b"\r\n", b"\n")
        if hashlib.sha256(sql).hexdigest() != expected:
            raise ValueError(f"{name}: checksum changed, append a new migration instead")

    if remaining:
        raise ValueError(f"unregistered migrations in {crate}: {', '.join(sorted(remaining))}")
    return len(entries)


if __name__ == "__main__":
    root = Path(__file__).resolve().parents[2]
    try:
        count = check_migrations(root / "adapters" / "ito-sqlite")
    except (OSError, ValueError) as error:
        sys.exit(f"FAIL: {error}")
    print(f"PASS: {count} SQLite migration checksums")
