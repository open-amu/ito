# SQLite store

## Entry

- [lib.rs](../../adapters/ito-sqlite/src/lib.rs) (`SqliteStore::open`, `backup`, `close`), [open.rs](../../adapters/ito-sqlite/src/open.rs) (`OpenMode`)
- Commit path: [commit.rs](../../adapters/ito-sqlite/src/commit.rs) → [commit/checked.rs](../../adapters/ito-sqlite/src/commit/checked.rs) → [projection.rs](../../adapters/ito-sqlite/src/projection.rs) → [commit/event.rs](../../adapters/ito-sqlite/src/commit/event.rs)
- Threads: [writer.rs](../../adapters/ito-sqlite/src/writer.rs), [writer/queue.rs](../../adapters/ito-sqlite/src/writer/queue.rs), [reader.rs](../../adapters/ito-sqlite/src/reader.rs)
- Windows profile: [file checks](../../adapters/ito-sqlite/src/open/file/windows.rs), [directory chain](../../adapters/ito-sqlite/src/open/file/windows/directory.rs) and [profile lock](../../adapters/ito-sqlite/src/writer/profile.rs)
- Schema: [open/schema/catalog.rs](../../adapters/ito-sqlite/src/open/schema/catalog.rs), [migrations/](../../adapters/ito-sqlite/migrations)

## Owns

One database per profile, one writer thread with 64 waiting jobs (8 of them kept for stops,
withdrawals and evidence), two read-only connections, a process lock, and all durable
projections, events, receipts and witnesses.

## Must not break

- Open both readers with the store. Never resolve the source path again for a live backup.
  Only backups compete for `backup_reader`. Each [Reader](../../adapters/ito-sqlite/src/reader.rs)
  returns its connection without an idle transaction and prevents reuse after panic.
- [Managed shutdown](../../adapters/ito-sqlite/src/shutdown.rs) gives both readers the same
  deadline. A timeout retains ownership. Plain close drains both. Close the backup reader
  first and keep `ProfileLock` until the last connection closes.
- Every task write goes through `CommitPlan` and `CheckedWrite`. The entry point picks the authority.
- A lost `COMMIT` acknowledgement is resolved before another job can reuse its key. Only a witnessed rollback is a definite failure.
- The writer generation is odd for the whole job. Playback reuse depends on that.
- WAL with `synchronous=FULL`. An open recomputes structure and runs each `validate` hook.
- On Windows, check the private parent and grants inherited by new files before locking.
  Reserve room on the resolved profile path for an [upgrade backup](../../adapters/ito-sqlite/src/open/backup.rs)
  and its lock. Backup destinations only need their own sidecars.
  Use one stored file name for the lock and journals. Keep the directory chain pinned
  until all connections close. Refuse reparse points and multiple file links.
- Opening an existing profile never creates a missing database. Creation is an explicit mode.
- Snapshots rebuild through legal transitions. Impossible facts are corruption.
- Error text never contains SQL, paths or request values.

The last entry of `SCHEMA` is version 16. [Migration 039](../../adapters/ito-sqlite/migrations/039_process_lock.sql)
adds one `process_lock` row. Its mark is either NULL or a nonzero 16-byte value shared with
the [process lifetime lock](recovery.md#process-lifetime-lock). An upgrade keeps every claim
and starts unmarked. The old lock record grants no proof. When coverage starts again,
commit the new mark before publishing it in the lock file.
[Ordinary open and restore](../../adapters/ito-sqlite/src/lib.rs) clear the mark in the recovery
transaction even if the lock file is absent.

Version 15 [migration 038](../../adapters/ito-sqlite/migrations/038_completion.sql)
adds [selection progress](../../adapters/ito-sqlite/src/projection/completion.rs) to tasks and events.
The columns `completion`, `verified_bytes` and `wanted_bytes` are present or absent together.
The task retains the selection version of a local seal. Upgraded rows remain unknown.
Guard byte-only updates and compare the whole result with the latest event. When decoding
the [named seal](../../adapters/ito-sqlite/src/checkpoint/record/completion.rs), check its bitmap too.
A count outside signed SQLite range fails the write with `OutOfRange`.
For an [inherited result](../decisions/recorded-completion.md), validate every intermediate
default and the selection named on each retirement, including unanswered creates.
Version 14 combines [metainfo](../../adapters/ito-sqlite/migrations/034_metainfo.sql),
[layouts before dispatch](../../adapters/ito-sqlite/migrations/035_preselection.sql),
[writer retirement](../../adapters/ito-sqlite/migrations/036_retirement.sql) and
[network budget shares](../../adapters/ito-sqlite/migrations/037_network_shares.sql).
[Earlier policies and sends](../../adapters/ito-sqlite/src/open/tests/upgrades/v13/network.rs)
retain one full share on upgrade.
[Retirement validation](../../adapters/ito-sqlite/src/open/schema/catalog/retirement.rs)
checks ownership, revision, retained events and exact selection membership after reopen.
[Metainfo](../../adapters/ito-sqlite/src/sources/metainfo.rs) validates the inventory on open and
checks the envelope digest after returning the read connection. [Retain the identity on release](../decisions/metainfo-with-claim.md).
Steps for a new one: [change-the-database-format](../playbooks/change-the-database-format.md).

[Profile discovery](../../adapters/ito-sqlite/src/open/profile.rs) reads identity under the writer lock.
[Restore](../../adapters/ito-sqlite/src/open/restore.rs) preserves the displaced database and journal
before activating the backup. [Inspect the displaced history](../../adapters/ito-sqlite/src/open/restore/displaced.rs)
on a private copy so SQLite cannot rewrite the original journals.
[Displaced identity](../../adapters/ito-sqlite/src/open/restore/displaced/identity.rs)
accepts a damaged application marker with a matching profile row. A known backup marker or any
foreign owner vetoes replacement. A confirmed maximum epoch remains exhausted.
An [interrupted archive](../../adapters/ito-sqlite/src/open/restore/archive.rs) retains both databases
even if the installed history has since become unreadable. Interrupted activation cannot become a fresh create.

## Tests

- [Reader handoff and path replacement](../../adapters/ito-sqlite/src/reader/tests.rs),
  [shutdown retry](../../adapters/ito-sqlite/src/shutdown/tests.rs) and
  [managed reads during backup](../../crates/ito-profile/src/playback/tests/completion/cancellation/backup.rs)
- Unit tests next to each module, upgrades in `adapters/ito-sqlite/src/open/tests/upgrades/`
- [Upgrade from v15 and damaged marks](../../adapters/ito-sqlite/src/open/tests/upgrades/v15.rs),
  [kill during v16 activation](../../adapters/ito-sqlite/src/open/tests/interruption/v15.rs)
- [Damaged or newer destination](../../adapters/ito-sqlite/src/open/tests/restore/displaced.rs), [managed restore](../../tests/contracts/libtorrent/profile/restore.rs)
- [Upgrade from v13](../../adapters/ito-sqlite/src/open/tests/upgrades/v13.rs), [metainfo transactions](../../adapters/ito-sqlite/src/commit/tests/sources/metainfo.rs)
- Contracts and crashes across crates: most of `tests/contracts/` and `tests/faults/`
- [Windows permissions, links and lock lifetime](../../tests/platform/windows/sqlite.rs)
- [Upgrade and restore at the Windows path limit](../../adapters/ito-sqlite/src/open/tests/upgrades/windows.rs)
