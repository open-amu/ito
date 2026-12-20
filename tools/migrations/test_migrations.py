"""Exercise the migration guard without editing the repository's SQL files."""

import hashlib
import tempfile
import unittest
from pathlib import Path

from check_migrations import check_migrations


class MigrationTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.crate = Path(directory.name)
        self.first = self.crate / "migrations" / "001_initial.sql"
        self.first.parent.mkdir()
        self.first.write_bytes(b"CREATE TABLE tasks(id INTEGER);\n")
        self.register(self.first)

    def register(self, path):
        digest = hashlib.sha256(path.read_bytes()).hexdigest()
        with (self.crate / "migrations.sha256").open("a", encoding="utf-8") as manifest:
            manifest.write(f"{digest}  migrations/{path.name}\n")

    def test_checkout_line_endings_are_ignored_but_edits_are_not(self):
        self.first.write_bytes(self.first.read_bytes().replace(b"\n", b"\r\n"))
        self.assertEqual(check_migrations(self.crate), 1)
        self.first.write_bytes(b"CREATE TABLE tasks(id TEXT);\r\n")
        with self.assertRaisesRegex(ValueError, "001_initial.sql: checksum changed"):
            check_migrations(self.crate)

    def test_renaming_or_deleting_a_pinned_migration_fails(self):
        renamed = self.first.rename(self.first.with_name("001_renamed.sql"))
        with self.assertRaisesRegex(ValueError, "missing or renamed"):
            check_migrations(self.crate)
        renamed.unlink()
        with self.assertRaisesRegex(ValueError, "missing or renamed"):
            check_migrations(self.crate)

    def test_new_sql_requires_a_new_manifest_entry(self):
        second = self.first.with_name("002_index.sql")
        second.write_bytes(b"CREATE INDEX by_id ON tasks(id);\n")
        with self.assertRaisesRegex(ValueError, "unregistered migrations"):
            check_migrations(self.crate)
        self.register(second)
        self.assertEqual(check_migrations(self.crate), 2)

    def test_a_registered_migration_cannot_reuse_a_number(self):
        duplicate = self.first.with_name("001_duplicate.sql")
        duplicate.write_bytes(self.first.read_bytes())
        self.register(duplicate)
        with self.assertRaisesRegex(ValueError, "expected migration 002"):
            check_migrations(self.crate)


if __name__ == "__main__":
    unittest.main(verbosity=2)
