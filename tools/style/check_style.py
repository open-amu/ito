"""Check Rust file conventions across both workspaces, including untracked modules.

M1 and M2 have mechanical failure cases. M3 allows a PR rationale, which only
reviewers can assess, so size findings stay visible without blocking an exception.
"""

import os
import sys
from pathlib import Path
from typing import Iterator, TextIO


EXCLUDED = {"target", "vendor", "third_party", "third-party"}
REFERENCE_MATERIAL = {"docs", "Ito-RFC-0001-Review-Kit"}


def module_paths(root: Path) -> Iterator[Path]:
    """Report linked directories as well as Rust files, without following links."""
    def fail(error):
        # os.walk otherwise silently skips unreadable directories.
        raise error

    for directory, children, names in os.walk(root, onerror=fail):
        parent = Path(directory)
        excluded = EXCLUDED | REFERENCE_MATERIAL if parent == root else EXCLUDED
        children[:] = sorted(
            name for name in children if not name.startswith(".") and name not in excluded
        )
        for name in children:
            if (parent / name).is_symlink():
                yield (parent / name).relative_to(root)
        for name in sorted(names):
            if name.endswith(".rs"):
                yield (parent / name).relative_to(root)


def has_module_docs(lines: list[str]) -> bool:
    for line in lines:
        if not line.startswith("//!"):
            break
        if line[3:].strip():
            return True
    return False


def is_test(path: Path) -> bool:
    return path.name == "tests.rs" or "tests" in path.parts or path.parts[0] == "bench"


def check_style(root: Path, diagnostics: TextIO) -> bool:
    passed = True
    checked = 0
    for path in module_paths(root):
        source_path = root / path
        if source_path.is_symlink():
            print(f"FAIL {path}: cannot verify a symlink as a Rust module", file=diagnostics)
            passed = False
            continue
        with source_path.open(encoding="utf-8") as source:
            lines = source.readlines()
        checked += 1
        if not has_module_docs(lines):
            print(f"FAIL M1 {path}: start with //! explaining the constraint", file=diagnostics)
            passed = False
        if path.name == "mod.rs":
            print(f"FAIL M2 {path}: use a named module file instead of mod.rs", file=diagnostics)
            passed = False
        if is_test(path):
            continue
        if len(lines) > 300:
            print(f"REVIEW M3 {path}: {len(lines)} lines, split or justify in the PR",
                  file=diagnostics)
        elif len(lines) > 200:
            print(f"WARN M3 {path}: {len(lines)} lines, aim for 200 or fewer", file=diagnostics)

    if not checked:
        print("FAIL: no Rust sources found", file=diagnostics)
        return False
    return passed


if __name__ == "__main__":
    try:
        if not check_style(Path(__file__).resolve().parents[2], sys.stderr):
            sys.exit(1)
    except (OSError, UnicodeError) as error:
        sys.exit(f"FAIL: {error}")
    print("PASS: Rust module headers and layout")
