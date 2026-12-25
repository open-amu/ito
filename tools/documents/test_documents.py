"""Exercise document checks in temporary trees without weakening the repository checks."""

import io
import os
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from check_documents import check_documents


class DocumentTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        # Ignore hooks, index settings and ignore rules of a developer's checkout.
        env = {name: value for name, value in os.environ.items() if not name.startswith("GIT_")}
        env.update(GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1")
        clean = patch.dict(os.environ, env, clear=True)
        clean.start()
        self.addCleanup(clean.stop)
        self.git("init", "-q")
        self.write(".gitignore", "target/\n.agent/work/\n")
        self.write("docs/README.md", "# Contents\n\n[Files](design/files.md)\n")
        self.write("docs/design/files.md", "# Files\n\n## 谁能写？\n")
        self.write(".agent/INDEX.md", "# Index\n\n[Rules](rules/README.md)\n")
        self.write(".agent/rules/README.md", "# Rules\n\n[Names](naming.md)\n")
        self.write(".agent/rules/naming.md", "# Names\n")

    def git(self, *args):
        subprocess.run(["git", *args], cwd=self.root, check=True)

    def write(self, name, text, *, add=True):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
        if add:
            self.git("add", "--", name)

    def check(self, *failures):
        """Expect exactly these failures, each given as a rule, a place and a reason."""
        diagnostics = io.StringIO()
        passed = check_documents(self.root, diagnostics)
        output = diagnostics.getvalue()
        self.assertEqual(passed, not failures, output)
        self.assertEqual(output.count("FAIL"), len(failures), output)
        for failure in failures:
            self.assertIn(failure, output)
        return output

    def files(self, text):
        self.write("docs/design/files.md", "# Files\n\n## 谁能写？\n\n" + text)

    def test_connected_pages_pass(self):
        self.files("[here](#谁能写) [up](../README.md) [folder](../design) [web](https://e.org/a_(b))\n")
        self.assertEqual(self.check(), "")

    def test_a_link_must_name_a_tracked_file_with_the_same_case(self):
        self.write("target/log.md", "", add=False)
        self.write(".agent/work/topic/notes.md", "", add=False)
        self.write("tools/new.py", "", add=False)
        self.git("update-index", "--add", "--cacheinfo", f"160000,{'1' * 40},native/vendor/lib")
        self.write("native/vendor/lib/README.md", "", add=False)
        for target in ("missing.md", "Files.md", "../../target/log.md", "../../tools",
                       "../../tools/new.py", "../../.agent/work/topic/notes.md",
                       "../../native/vendor/lib/README.md"):
            with self.subTest(target=target):
                self.files(f"[text]({target})\n")
                self.check(f"FAIL D6 docs/design/files.md:5: {target} is not tracked by Git")
        self.files("[submodule](../../native/vendor/lib) [root](../..)\n")
        self.check()

    def test_a_link_follows_uncommitted_additions_and_deletions(self):
        self.files("[text](../../tools/new.py)\n")
        self.write("tools/new.py", "", add=False)
        self.check("tools/new.py is not tracked by Git")
        self.git("add", "tools/new.py")
        self.check()
        (self.root / "tools/new.py").unlink()
        self.check("tools/new.py is not tracked by Git")

    def test_a_link_cannot_leave_the_repository(self):
        for target in ("../../../evidence/a.md", "/docs/README.md"):
            with self.subTest(target=target):
                self.files(f"[text]({target})\n")
                self.check(f"FAIL D6 docs/design/files.md:5: {target} leaves the repository")

    def test_every_link_form_is_checked(self):
        for text in ('[a](gone.md "title")', "[a](<gone.md>)", "![a](gone.md)",
                     "[`code`](gone.md)", "[a]: gone.md"):
            with self.subTest(text=text):
                self.files(text + "\n")
                self.check("FAIL D6 docs/design/files.md:5: gone.md")
        self.write("docs/design/two words.svg", "")
        self.files("[a](two%20words.svg) [b](<two words.svg>)\n")
        self.check()

    def test_examples_in_code_are_not_links(self):
        self.files("`[a](gone.md)`\n\n```md\n[a](gone.md)\n# 谁能写\n```\n\n"
                   "- item\n\n  ~~~\n  ```\n  [a](gone.md)\n  ~~~\n")
        self.check()
        self.files("```md\ncode\n```\n[a](gone.md)\n")
        self.check("FAIL D6 docs/design/files.md:8: gone.md")

    def test_an_anchor_must_name_a_heading(self):
        self.files("## Read `now`, later\n\n## Same\n\n## Same\n\n<a id=\"fixed\"></a>\n\n"
                   "[a](#read-now-later) [b](#same-1) [c](#fixed) [d](../README.md#contents)\n")
        self.check()
        self.files("[a](#same) [b](../README.md#Contents)\n")
        self.check("docs/design/files.md has no heading #same",
                   "docs/README.md has no heading #Contents")

    def test_docs_pages_are_listed_directly_in_the_contents(self):
        self.write("docs/design/playback.md", "# Playback\n")
        self.files("[next](playback.md)\n")
        self.check("FAIL D9 docs/design/playback.md: not listed in docs/README.md")

    def test_a_new_page_is_checked_before_it_is_added(self):
        self.write("docs/design/playback.md", "[a](gone.md)\n", add=False)
        self.check("FAIL D9 docs/design/playback.md: not listed",
                   "FAIL D6 docs/design/playback.md:1: gone.md")

    def test_an_unused_definition_does_not_list_a_page(self):
        self.write("docs/design/playback.md", "# Playback\n")
        self.write(".agent/rules/errors.md", "# Errors\n")
        contents = "[Files](design/files.md)\n\n[Play  back]: design/playback.md\n"
        index = "[Rules](rules/README.md)\n\n[errors]: rules/errors.md\n"
        for unused in ("", "[Play back](design/files.md)\n", "`[play back]`\n",
                       "[play back][other]\n"):
            with self.subTest(unused=unused):
                self.write("docs/README.md", contents + unused)
                self.write(".agent/INDEX.md", index)
                self.check("FAIL D9 docs/design/playback.md: not listed",
                           "FAIL D9 .agent/rules/errors.md: cannot be reached")
        for used in ("[play back]", "[Play Back][]", "[text][play back]", "[`a`][play back]"):
            with self.subTest(used=used):
                self.write("docs/README.md", contents + used + "\n")
                self.write(".agent/INDEX.md", index + "See [errors].\n")
                self.check()

    def test_agent_pages_are_reachable_from_the_index(self):
        self.write(".agent/map/files.md", "# Files\n\n[loop](playback.md)\n")
        self.write(".agent/map/playback.md", "# Playback\n\n[loop](files.md)\n")
        self.files("[outside](../../.agent/map/files.md)\n")
        self.check("FAIL D9 .agent/map/files.md: cannot be reached",
                   "FAIL D9 .agent/map/playback.md: cannot be reached")

    def test_stage_numbers_stay_out_of_descriptions(self):
        for text in ("完成于E4阶段", "E5", "see E4.x", "`E3`"):
            with self.subTest(text=text):
                self.files(text + "\n")
                self.check("FAIL D9 docs/design/files.md:5: stage number E")
        self.files("0xE5 E2E FILE_E5 E10 [rule E5](../../.agent/rules/README.md)\n")
        self.check()

    def test_plans_and_rules_may_use_numbers(self):
        self.write("docs/README.md", "[Files](design/files.md) [Plan](plans/port.md)\n")
        self.write("docs/plans/port.md", "# E6\n")
        self.write(".agent/rules/naming.md", "# Names\n\n- **E1 must** fail loudly.\n")
        self.check()

    def test_local_paths_are_refused_even_in_code(self):
        for text in ("/Users/someone/ito", "/home/ci-1/ito", "C:\\Users\\someone", "file:///tmp/a"):
            with self.subTest(text=text):
                self.files(f"```sh\ncd {text}\n```\n")
                self.check("FAIL D6 docs/design/files.md:6: local path")
        self.files("`/Users/<name>` and /home\n")
        self.check()

    def test_long_pages_are_reported_without_failing(self):
        contents = "[Files](design/files.md) [Words](reference/glossary.md) [Plan](plans/port.md)\n"
        self.write("docs/README.md", contents)
        for name, limit in (("docs/design/files.md", 150), ("docs/plans/port.md", 100),
                            (".agent/rules/naming.md", 150)):
            self.write("docs/plans/port.md", "")
            self.write("docs/reference/glossary.md", "word\n" * 400)
            with self.subTest(name=name):
                self.write(name, "text\n" * limit)
                self.assertEqual(self.check(), "")
                self.write(name, "text\n" * (limit + 1))
                self.assertIn(f"REVIEW D8 {name}: {limit + 1} lines", self.check())
                self.write(name, "")

    def test_missing_documents_cannot_pass(self):
        (self.root / "docs/README.md").unlink()
        self.check("FAIL: docs/README.md not found")


if __name__ == "__main__":
    unittest.main()
