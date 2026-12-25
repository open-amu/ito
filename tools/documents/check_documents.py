"""Check the pages under docs/ and .agent/ and both entry pages at the root.

D6 and D9 have mechanical failure cases. D8 is a target that a PR may justify,
so long pages stay visible without blocking. Paths are compared with a walk of
the tree, because a case-insensitive disk would hide what fails in a Linux clone.
"""

import os
import posixpath
import re
import sys
from pathlib import Path
from typing import Iterator, NamedTuple, TextIO
from urllib.parse import unquote


# Build output, notes and submodules are absent from a plain clone.
ABSENT = {".git", "target", "vendor", "__pycache__"}
NOTES = ".agent/work"
ENTRY_PAGES = {"README.md", "AGENTS.md"}
CONTENTS = "docs/README.md"
INDEX = ".agent/INDEX.md"

FENCE = re.compile(r"\s*(`{3,}|~{3,})")
CODE_SPAN = re.compile(r"(?<!`)(`+)(?!`).*?(?<!`)\1(?!`)")
LINK = re.compile(r"\]\(\s*(?:<([^>]*)>|([^)\s]+))(?:\s+[\"'][^)]*)?\s*\)")
REFERENCE = re.compile(r"\s{0,3}\[(?!\^)[^\]]+\]:\s*<?([^>\s]+)")
SCHEME = re.compile(r"[A-Za-z][A-Za-z0-9+.-]+:")
HEADING = re.compile(r"\s{0,3}#{1,6}\s+(.+?)(?:\s+#+)?\s*$")
HTML_ANCHOR = re.compile(r"<a\s+(?:id|name)=\"([^\"]+)\"")
RULE_LINK = re.compile(r"\[[^\]]*\]\([^)]*\.agent/rules/[^)]*\)")
STAGE = re.compile(r"(?<![0-9A-Za-z_])E[0-9](?:\.[0-9x]+)?(?![0-9A-Za-z_])")
LOCAL_PATH = re.compile(r"(?:/Users|/home)/[A-Za-z0-9._-]+|[A-Za-z]:\\Users\\|file://")


class Link(NamedTuple):
    line: int
    path: str
    anchor: str


class Page(NamedTuple):
    lines: list
    prose: list
    links: list
    anchors: set


def checkout(root: Path) -> set:
    """List every file and directory of a plain clone relative to the root."""
    def fail(error):
        # os.walk otherwise silently skips unreadable directories.
        raise error

    found = {"."}
    for directory, children, names in os.walk(root, onerror=fail):
        parent = Path(directory).relative_to(root)
        children[:] = sorted(
            name for name in children
            if name not in ABSENT and (parent / name).as_posix() != NOTES
        )
        found.update((parent / name).as_posix() for name in children + names)
    return found


def prose_lines(lines: list) -> Iterator[tuple]:
    """Yield numbered lines outside fenced code, which may show any syntax."""
    fence = ""
    for number, line in enumerate(lines, 1):
        marker = FENCE.match(line)
        if fence:
            if marker and marker[1].startswith(fence) and not line.strip(" \t`~"):
                fence = ""
        elif marker:
            fence = marker[1]
        else:
            yield number, line


def heading_anchor(heading: str) -> str:
    """Follow GitHub: drop punctuation, keep letters of any script."""
    text = re.sub(r"\[([^\]]*)\]\([^)]*\)", r"\1", heading).lower()
    return re.sub(r"[^\w\- ]", "", text).replace(" ", "-")


def read_page(path: Path) -> Page:
    lines = path.read_text(encoding="utf-8").splitlines()
    prose = list(prose_lines(lines))
    links, anchors, repeated = [], set(), {}
    for number, line in prose:
        anchors.update(HTML_ANCHOR.findall(line))
        heading = HEADING.match(line)
        if heading:
            anchor = heading_anchor(heading[1])
            count = repeated[anchor] = repeated.get(anchor, -1) + 1
            anchors.add(f"{anchor}-{count}" if count else anchor)
        plain = CODE_SPAN.sub("", line)
        targets = [match[1] or match[2] for match in LINK.finditer(plain)]
        reference = REFERENCE.match(plain)
        if reference:
            targets.append(reference[1])
        for target in filter(None, targets):
            if not SCHEME.match(target):
                target, _, anchor = target.partition("#")
                links.append(Link(number, unquote(target), unquote(anchor)))
    return Page(lines, prose, links, anchors)


def destination(page: str, link: Link) -> str:
    if not link.path:
        return page
    return posixpath.normpath(posixpath.join(posixpath.dirname(page), link.path))


def broken_links(root: Path, name: str, pages: dict, tree: set) -> Iterator[tuple]:
    for link in pages[name].links:
        target = destination(name, link)
        if link.path.startswith("/") or target.startswith(".."):
            yield link.line, f"{link.path} leaves the repository"
        elif target not in tree:
            yield link.line, f"{link.path} is not in a clone, check the path and its case"
        elif link.anchor and target.endswith(".md"):
            if target not in pages:
                pages[target] = read_page(root / target)
            if link.anchor not in pages[target].anchors:
                yield link.line, f"{target} has no heading #{link.anchor}"


def unlisted(pages: dict) -> Iterator[tuple]:
    """A reader finds docs/ in one table. Agents may follow several pages."""
    listed = {destination(CONTENTS, link) for link in pages[CONTENTS].links}
    reached, pending = {INDEX}, [INDEX]
    while pending:
        name = pending.pop()
        for target in {destination(name, link) for link in pages[name].links} - reached:
            if target.startswith(".agent/") and target in pages:
                reached.add(target)
                pending.append(target)
    for name in pages:
        if name.startswith("docs/") and name != CONTENTS and name not in listed:
            yield name, f"not listed in {CONTENTS}"
        if name.startswith(".agent/") and name not in reached:
            yield name, f"cannot be reached from {INDEX}"


def stage_numbers(page: Page) -> Iterator[tuple]:
    for number, line in page.prose:
        text = LINK.sub("]", RULE_LINK.sub("", line))
        for stage in STAGE.findall(text):
            yield number, f"stage number {stage}, name the topic instead"


def size_limit(name: str) -> int:
    if name == INDEX:
        return 80
    return 100 if name.startswith("docs/plans/") else 150


def is_glossary(name: str) -> bool:
    return name == "docs/reference/glossary.md" or name.startswith(".agent/rules/terms/")


def check_documents(root: Path, diagnostics: TextIO) -> bool:
    tree = checkout(root)
    names = sorted(
        name for name in tree
        if name in ENTRY_PAGES or name.endswith(".md") and name.startswith(("docs/", ".agent/"))
    )
    missing = [name for name in (CONTENTS, INDEX) if name not in names]
    if missing:
        print(f"FAIL: {' and '.join(missing)} not found", file=diagnostics)
        return False

    pages = {name: read_page(root / name) for name in names}
    problems = [("D9", name, reason) for name, reason in unlisted(pages)]
    for name in names:
        page = pages[name]
        problems += [("D6", f"{name}:{line}", reason)
                     for line, reason in broken_links(root, name, pages, tree)]
        problems += [("D6", f"{name}:{number}", "local path of one machine")
                     for number, line in enumerate(page.lines, 1) if LOCAL_PATH.search(line)]
        if not name.startswith((".agent/", "docs/plans/")):
            problems += [("D9", f"{name}:{line}", reason)
                         for line, reason in stage_numbers(page)]
        if len(page.lines) > size_limit(name) and not is_glossary(name):
            print(f"REVIEW D8 {name}: {len(page.lines)} lines, aim for {size_limit(name)}, "
                  "split or justify in the PR", file=diagnostics)
    for rule, place, reason in problems:
        print(f"FAIL {rule} {place}: {reason}", file=diagnostics)
    return not problems


if __name__ == "__main__":
    try:
        if not check_documents(Path(__file__).resolve().parents[2], sys.stderr):
            sys.exit(1)
    except (OSError, UnicodeError) as error:
        sys.exit(f"FAIL: {error}")
    print("PASS: document links, indexes and stage numbers")
