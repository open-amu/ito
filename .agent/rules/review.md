# Branches, commits and review

- **G1 must** Branches are named `<type>/<scope>-<topic>`, with type `feat`, `fix`,
  `refactor`, `test`, `ci` or `docs`, for example `feat/runtime-dispatch-recovery`. [review]
- **G2 must** Commit messages are `type(scope): imperative summary`. The scope is
  `domain`, `ports`, `engine`, `runtime`, `sqlite`, `architecture`, `tools`, `ci` or
  `docs`. One commit does one thing and passes the checks on its own. A reproduction
  committed before its fix follows Q4. [review]
- **G3 must** The PR states behaviour before and after, the effect on durable formats, how
  to roll back, and the rule or deviation IDs involved. [review]
- **G4 must** Review along one real call path and cite rule IDs. The steps are in
  [review-a-pr](../playbooks/review-a-pr.md). [review]

## Pre-merge checklist

- [ ] `./tools/check.sh` passes locally and every commit builds on its own.
- [ ] New names follow the glossary. New modules and types have one duty and one owner (N1, M5, T5).
- [ ] Every state change has its four outcomes. Event and projection commit together (W6).
- [ ] A new `Write` completes all of W3. A new error states the next step (R2).
- [ ] Every new queue, handle, thread and lease names owner, capacity, cancellation and release (E5).
- [ ] Behaviour changes have positive and negative tests. Fixes have a test that failed first (Q4, Q5).
- [ ] Durable formats and irreversible behaviour state compatibility and rollback conditions (P1, P2, G3).
- [ ] Affected documents, map pages and evidence are updated without copying rules (D5, D7).

## Deviations

IDs increase in order of registration and are never reused.

**Open:** none.

**Resolved:** X1–X11. Before reintroducing one of these patterns, know why it was removed.

| ID | Rules | What was fixed |
|---|---|---|
| X1 | N2, M5 | User intent and writer control are separate concepts in every layer |
| X2 | N2 | Host plans match host transactions by name |
| X3 | N1, T5 | `Writers` owns the writer set |
| X4 | M6 | Pause and resume have their own entries and decision tables |
| X5 | M9 | Stop targets and inventory keys list every write variant |
| X6 | N4 | Restore, resume and recovery are different words |
| X7 | D5 | Plans hold routes and acceptance, rules live only in the rule pages |
| X8 | B4 | The Rust file check and its tests run in `check.sh` |
| X9 | Q4, B4 | CI refuses leftover `#[ignore]` on both platforms |
| X10 | N4 | Restore, replay and recovery are separated in the documents |
| X11 | [behaviour](behaviour.md#restart) | Bounded in-database checkpoints are distinct from external file publication |
