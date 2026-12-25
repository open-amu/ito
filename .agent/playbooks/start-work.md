# Start a piece of work

1. Look for leftovers: `ls .agent/work`. For every folder whose branch is already merged,
   run [after-merge](after-merge.md) first. Leave folders of unmerged branches alone.
2. Read [INDEX](../INDEX.md), then the map page of the subsystem and the decisions it links.
3. Create `.agent/work/<branch>/notes.md` from the template below. Replace `/` in the branch
   name with `-`. Git ignores `.agent/work/`, so each worktree has its own.
4. Keep the notes current while you work: after each confirmed fact, each failed attempt,
   and before the context gets long. The next session starts from this file.

Skip steps 3 and 4 for a question or a change that fits in one sitting and leaves nothing to
remember.

## Template for `notes.md`

```markdown
# <branch>

## Goal
What is asked, in one or two sentences. What is out of scope.

## Confirmed
- Fact, and how it was checked (file:line, command, result).

## Tried
- What was attempted, what happened, why it was dropped.

## Unresolved
- Open question, and who or what can answer it.

## To keep
- [ ] What should outlive this branch → which page it belongs in.
```

Scripts, patches and measurement summaries may sit next to `notes.md`. Large raw data does not
belong there, and neither do keys, tokens or tracker addresses.
