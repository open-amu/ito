"""Test link rejection with identical contents even on an unprivileged Windows host."""

from contextlib import contextmanager
from pathlib import Path
from unittest.mock import patch


@contextmanager
def linked_copy(alias: Path, source: Path):
    try:
        alias.symlink_to(source)
    except OSError as error:
        if getattr(error, "winerror", None) != 1314:
            raise
        # No symbolic link privilege. Model only this entry's file type so
        # unrelated directory and content checks still access the real tree.
        alias.write_bytes(source.read_bytes())
        original = Path.is_symlink
        with patch.object(Path, "is_symlink", lambda path: path == alias or original(path)):
            yield
    else:
        yield
