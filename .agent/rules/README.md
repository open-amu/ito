# Engineering rules

These pages are the authoritative rules for how Ito code is organized, named,
verified and submitted. [behaviour.md](behaviour.md) decides external behaviour. Plans
decide what is built and when. Reviews cite rule IDs, for example "violates M8".

| Page | Rules |
|---|---|
| [behaviour.md](behaviour.md) | I1–I6, contracts, scenario numbers T01–T15 and B01–B07 |
| [naming.md](naming.md) | N1–N5 and the glossary |
| [layering-and-modules.md](layering-and-modules.md) | A1–A6, M1–M9 |
| [types-and-state.md](types-and-state.md) | T1–T10, W1–W6 |
| [resources-and-errors.md](resources-and-errors.md) | E1–E8, R1–R6 |
| [persistence.md](persistence.md) | P1–P8 |
| [documents.md](documents.md) | D1–D8 |
| [tests-and-tooling.md](tests-and-tooling.md) | Q1–Q8, B1–B4 |
| [review.md](review.md) | G1–G4, pre-merge checklist, deviations |

## Strength

| Word | Meaning |
|---|---|
| **must** / **must not** | A violation blocks the merge |
| **should** | Explain any exception in the PR, with the replacement safeguard |
| **may** | Recommended, never enforced |

Each rule ends with how it is checked. `[tool]` means `./tools/check.sh` fails.
`[test]` means an automated test has to exist. `[review]` means a reviewer checks it.

## Changing a rule

- These pages are the only source. Other pages link here and never restate a rule.
- Change a rule in the same PR as the code it affects. A new rule names the real
  failure it prevents. A relaxed rule names what replaces the old safeguard.
- An exception that cannot be fixed yet goes into the open deviations in
  [review.md](review.md). An unregistered deviation is a violation.
- IDs are never renumbered or reused. The two-digit scenario numbers such as `T06` and
  `B04` in [behaviour.md](behaviour.md) are a different series from the rules `T1`–`T10`
  and `B1`–`B4`.
