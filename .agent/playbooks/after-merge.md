# After a merge

Do this once per merged branch, at the latest at the start of the next session.

## 1. Find merged branches

Pull requests are squash-merged, so `git branch --merged` misses them. Compare the folder
names in `.agent/work/` with `gh pr list --state merged --json number,headRefName,mergeCommit`.
A branch that is closed without a merge is not merged: ask before touching its notes.

## 2. Move what should last

Go through "To keep" in `notes.md` line by line, then skim "Confirmed" and "Tried" for
anything that was missed.

| Kind of finding | Goes to |
|---|---|
| Where code lives, an invariant, a matching test | [map/](../map/overview.md) |
| A measured or verified result | `evidence/`, with commit, date, platform and scope |
| A choice, or an option that was tried and rejected | `decisions/`, one page each |
| A step that others will repeat | `playbooks/` |
| A rule, with the failure it prevents | [rules/](../rules/README.md) |
| What a person should know about the behaviour | The matching page in `docs/` |
| Unfinished work | A plan in `docs/plans/` |

Replace outdated text. Do not append a history to a page.

## 3. Update index and log

- Add new pages to [INDEX](../INDEX.md).
- Add an entry to `log/<year>-<month>.md`: number, merge commit, what changed, and links to
  the pages that hold the detail. At most 10 lines.

## 4. Check, then delete

1. Every "To keep" line is ticked and its target page exists.
2. `python3 -B tools/documents/check_documents.py` passes, and nothing contains accounts, keys or raw logs.
3. Delete that one folder in `.agent/work/`. Never delete the whole directory.

The page updates are a normal change: commit them on a branch when the maintainer agrees.
