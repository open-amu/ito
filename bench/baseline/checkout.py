"""An offline, detached benchmark checkout owns all build products until session exit."""

from contextlib import contextmanager
import json
import re
import shutil
import subprocess

from bench.baseline.manifest import BRIDGE, run


def revision(root, value):
    """No ref names supplied by a measured child can reach git."""
    if value != "HEAD" and not re.fullmatch("[0-9a-f]{40}", value):
        raise ValueError("expected a full revision")
    return run(root, "git", "rev-parse", "--verify", value + "^{commit}")


def populate(root, tree):
    # Nested local clones keep both the original .git/modules and its checked
    # out branch untouched. No remote fallback and no recursive initialization.
    pins = json.loads((tree / BRIDGE / "sources.lock").read_text())
    library = BRIDGE / "vendor/libtorrent"
    for name, relative in (("libtorrent", library), ("try_signal", library / "deps/try_signal")):
        expected = pins[name]["commit"]
        if not re.fullmatch("[0-9a-f]{40}", expected):
            raise ValueError("invalid submodule revision")
        run(tree, "git", "clone", "--quiet", "--shared", "--no-checkout",
            str(root / relative), str(tree / relative))
        run(tree / relative, "git", "checkout", "--quiet", "--detach", expected)
    # Verification rejects symlinks and hardlinks. A private APFS clone
    # avoids retaining a second copy of Boost once the trial ends.
    cache = root / "target/native-src"
    if cache.is_symlink():
        raise ValueError("unexpected source cache link")
    (tree / "target").mkdir()
    shutil.copytree(cache, tree / "target/native-src", symlinks=True)


@contextmanager
def detached(root, commit):
    parent = root / "target/baseline/worktrees"
    parent.mkdir(parents=True, mode=0o700, exist_ok=True)
    if parent.resolve() != parent or revision(root, commit) != commit:
        raise ValueError("unexpected worktree location")
    tree = parent / commit
    if tree.exists() or tree.is_symlink():
        raise ValueError("worktree already exists")
    run(root, "git", "worktree", "add", "--quiet", "--detach", str(tree), commit)
    try:
        populate(root, tree)
        yield tree
    finally:
        # Never remove a pre-existing worktree or one now checked out by a user.
        if (not tree.is_symlink() and run(tree, "git", "rev-parse", "HEAD") == commit
                and run(tree, "git", "rev-parse", "--abbrev-ref", "HEAD") == "HEAD"):
            subprocess.run(["git", "worktree", "remove", "--force", tree], cwd=root, check=True)
        else:
            raise ValueError("worktree ownership changed")
