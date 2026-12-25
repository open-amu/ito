# Documents and comments

- **D1 must** Every public item is documented: observable side effects, retry
  conditions, cancellation semantics and who releases what. [tool: `missing_docs`]
- **D2 must** Comments say why something has to be done this way, never what the code
  does. A constraint that a later refactoring could break needs a comment, for example
  why a late binding must be kept. [review]
- **D3 must** Code, comments, commit messages and `.agent/` are in English. Documents
  under `docs/` are in Chinese. [review]
- **D4 must not** Leave `TODO`, `FIXME` or `XXX` comments. Unfinished work goes into a
  plan under `docs/plans/`. [review]
- **D5 must** Every fact has one home, and other places link to it. [review]

  | Home | Holds |
  |---|---|
  | [behaviour.md](behaviour.md) | External behaviour: invariants, contracts, scenario numbers |
  | `docs/` | How Ito works today, for people, in Chinese |
  | `docs/plans/` | Work in progress: goal, non-goals, steps, done-when, status |
  | `.agent/rules/` | Rules and glossary |
  | `.agent/map/` | Where the code is and what it must not break |
  | `.agent/evidence/` | Verified results with commit, date and scope |
  | `.agent/decisions/` | Choices made and options rejected, with the reason |

- **D6 must** `.agent/` is public and self-contained. Link only to tracked files.
  Never include local paths, accounts, keys, host names or raw logs. The same holds
  for `docs/`. [tool: links, anchors and local paths. Review: the rest]
  Prevents: broken links in a clone, and private data in a public repository.
- **D7 must** Update the affected map, evidence and decision pages in the same branch as
  the code. Working notes stay in `.agent/work/<branch>/`, which Git ignores, until
  [after-merge](../playbooks/after-merge.md) files or drops them. [review]
  Prevents: maps that describe a deleted module, and findings lost with a session.
- **D8 should** Keep a page to one topic: 150 lines, `INDEX.md` 80 lines, a plan 100 lines.
  Only the glossary may be longer. [tool: reports pages over the limit]
  Prevents: pages that nobody reads to the end.
- **D9 must** List every page of `docs/` in [docs/README.md](../../docs/README.md), and make
  every page of `.agent/` reachable from [INDEX.md](../INDEX.md). Outside `docs/plans/`,
  pages in `docs/` name a topic, never a stage number such as `E4`. [tool] They hold no
  history of PRs and no promises about later work. [review]
  Prevents: pages that nobody finds, or that read like an acceptance report.

## Style for `docs/`

Open each page with one or two sentences on what it covers. Explain a term when it first
appears. Prefer a plain word to a technical one. Put a table of contents in
`docs/README.md`, not in every page.
