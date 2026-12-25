# Persistence and migrations

The working steps are in
[change-the-database-format](../playbooks/change-the-database-format.md).

- **P1 must** Migration files that reached `main` are append-only. Never edit, rename
  or delete one. [tool: digest list and CI comparison]
- **P2 must** Bring a migration that has not reached `main` into the final form of its
  version before merging. Never write upgrade code or samples for a version that was
  never released. [review]
- **P3 must** Register each version in
  [SCHEMA](../../adapters/ito-sqlite/src/open/schema/catalog.rs) with its scripts and its
  `before`, `after` and `validate` hooks. The current version derives from that list.
  A new script also appends its digest to
  [migrations.sha256](../../adapters/ito-sqlite/migrations.sha256). [tool]
- **P4 must** Tables are `STRICT`. Constrain domain invariants again with `CHECK`,
  foreign keys and unique indexes, and use triggers as a second line of defence for
  the critical ones. [test]
- **P5 must** Never trust the version number alone when opening a database. Compare the
  table structure first, then run each version's `validate` hook. [test]
- **P6 must** Historical samples are named `fixtures/v<version>_<scenario>.sql`. Their
  content is fixed and never follows a new migration. [review]
- **P7 must** Every new version has tests for a fresh database, a step-by-step upgrade,
  rollback with a kept backup after a failed upgrade, and reopening after the
  upgrade. [test]
- **P8 must not** Store the ordinal of a Rust enum. Map it explicitly to text or a
  separate encoding in the storage layer. [review]
