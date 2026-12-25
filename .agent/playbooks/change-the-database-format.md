# Change the database format

Rules: [persistence](../rules/persistence.md). Code: [store](../map/store.md).

1. Decide whether a new version is needed. If the last version in
   [catalog.rs](../../adapters/ito-sqlite/src/open/schema/catalog.rs) has not reached `main`, change
   it in place (P2). Otherwise append a new one. Never edit an old script.
2. Before changing anything, save a sample of the current version if there is none:
   `adapters/ito-sqlite/src/open/tests/fixtures/v<version>_<scenario>.sql`. Include the states
   that the change touches, such as open actions and unsettled exits.
3. Write `adapters/ito-sqlite/migrations/NNN_name.sql`. Tables are `STRICT`, with `CHECK`,
   foreign keys and unique indexes that repeat the domain rules (P4).
4. Append its digest: in `adapters/ito-sqlite`, run
   `shasum -a 256 migrations/NNN_name.sql >> migrations.sha256`.
5. Register the version in `SCHEMA`:
   - `before` refuses content that cannot be carried over;
   - `after` checks the result inside the same transaction;
   - `validate` runs on every open and must accept every legal state, including old data.
6. Add codecs with explicit text or numbers, never enum ordinals (P8).
7. Tests (P7): a fresh database, a step-by-step upgrade from the sample, a failing upgrade that
   leaves the kept backup usable, reopening after the upgrade, and damaged rows that must be
   refused. Upgrade tests live in `adapters/ito-sqlite/src/open/tests/upgrades/`.
8. If recovery reads the new facts, add a crash test, see
   [write-a-crash-test](write-a-crash-test.md).
9. In the PR, state the version, what an older build does with the new file (it refuses to
   open it) and how to go back (the backup made before the upgrade).
10. Update [store](../map/store.md) and the persistence page in `docs/`.

Quick checks: `python3 -B tools/migrations/check_migrations.py` and
`cargo test -p ito-sqlite --locked open::`.
