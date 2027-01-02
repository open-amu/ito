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

Version 17 includes [larger checkpoints and metadata](../../adapters/ito-sqlite/migrations/057_import_limits.sql), [paged members](../../adapters/ito-sqlite/migrations/058_file_members.sql), [reservations](../../adapters/ito-sqlite/migrations/059_named_members.sql) and [deletion evidence](../../adapters/ito-sqlite/migrations/060_member_evidence.sql). [Task commands](../../adapters/ito-sqlite/migrations/051_task_commands.sql)
extend both discriminants and restore the event guards in that transaction.
[Task settings](../../adapters/ito-sqlite/migrations/052_task_settings.sql)
keep the accepted operands and [queue order](../../adapters/ito-sqlite/src/projection/queue.rs).
[Validate](../../adapters/ito-sqlite/src/projection/settings/validate.rs) the receipts and operands after pruning.
[Transfer continuity](../../adapters/ito-sqlite/migrations/053_transfer_continuity.sql) bounds route reuse by version.
[Tracker edits](../../adapters/ito-sqlite/migrations/054_tracker_edits.sql) store the effective
[replacement batch](../../adapters/ito-sqlite/src/sources/trackers.rs) separately from the original creation input.
[Optional rates](../../adapters/ito-sqlite/migrations/055_optional_rates.sql) preserve finite totals and overlaps.
[Cutover](../../adapters/ito-sqlite/src/network/cutover.rs) freezes the old sequence range in [056](../../adapters/ito-sqlite/migrations/056_session_grants.sql).
[Decode](../../adapters/ito-sqlite/src/network/record.rs) both slots before [budget checks](../../adapters/ito-sqlite/src/network/session/budget.rs).
The [copy and cleanup ledgers](export-and-delete.md) use scripts 049 and 050.
[Migration 048](../../adapters/ito-sqlite/migrations/048_sharing_intents.sql)
binds a [policy and its first proven stop](sharing.md) to the original
receipt. After pruning, [check](../../adapters/ito-sqlite/src/checkpoint/sharing/intents/validate.rs)
both directions, ordering, fingerprint, reason and digest on every open.
[Retained settings events](../../adapters/ito-sqlite/src/watch/event/setting.rs)
carry a separate digest of the public row. Check it and the original
operation via the receipt sequence on open and delivery
even when the preceding revision has already expired.
[Migration 047](../../adapters/ito-sqlite/migrations/047_exit_reviews.sql)
records each [exit review](recovery.md) without granting a future takeover.
[Migration 046](../../adapters/ito-sqlite/migrations/046_replacement.sql)
guards [replacement](../../adapters/ito-sqlite/src/selection/saved/replacement.rs)
within an existing claim. [Migration 045](../../adapters/ito-sqlite/migrations/045_recheck.sql)
links each [check](../../adapters/ito-sqlite/src/open/schema/catalog/recheck.rs)
to its command and the dispatch obligation that can survive a cancellation.
[Migration 044](../../adapters/ito-sqlite/migrations/044_source_keys.sql)
keeps the [active and reserved key versions](../../adapters/ito-sqlite/src/keys.rs) separate.
Validate both on open. Restore discards any reservation and preserves the active version.
[Migration 043](../../adapters/ito-sqlite/migrations/043_host_tasks.sql)
allows only [original selection links](../../adapters/ito-sqlite/src/selection/add.rs)
to start at control version one. Validate [unfinished windows](../../adapters/ito-sqlite/src/open/schema/catalog/add_windows.rs)
before [supersession](../../adapters/ito-sqlite/src/authority/window.rs).
[Migration 042](../../adapters/ito-sqlite/migrations/042_saved_files.sql)
links the first [visible spelling](../decisions/saved-files.md) to its claim.
[Migration 041](../../adapters/ito-sqlite/migrations/041_torrent_names.sql)
keeps the [title and payload spellings](../../adapters/ito-sqlite/src/sources/metainfo/names.rs)
together until release. Then retain the title and digests only.
[Migration 040](../../adapters/ito-sqlite/migrations/040_completion_invalidations.sql)
starts with no invalidations. For [direct playback](playback.md), resolve the
[inherited group](../../adapters/ito-sqlite/src/selection/inherited.rs) from the current claims and the predecessor's
selected files. Its first default can have the same version as an explicit replacement.
[Both sources](../../adapters/ito-sqlite/src/playback/selection.rs) check membership against
the stored choice and every selected claim against the current execution. Reuse only the
[immutable coordinates](../../adapters/ito-sqlite/src/playback/spans.rs) after the decision expires.
Recheck the [original grant](../../adapters/ito-sqlite/src/playback/direct.rs) before accepting the
[submitted plan](../../adapters/ito-sqlite/src/commit/invalidation.rs). Match its expected task and
piece to that grant and sealed file coverage, then recheck the claim before withdrawing progress.
Keep one immutable row per affected retirement. Its execution, revision and piece identify a lost commit reply.
[Rebuild](../../adapters/ito-sqlite/src/projection/read/retirement.rs) the extra revision only before dispatch.
[Validate](../../adapters/ito-sqlite/src/open/schema/catalog/invalidations.rs) even after pruning the event
or collecting the old bitmap at the first repair seal. While retained, check that the piece intersects
a complete nonempty member of the retirement's historical selection. Roll back from the pre-upgrade backup.

Version 16 [migration 039](../../adapters/ito-sqlite/migrations/039_process_lock.sql)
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
- [Upgrade from v16](../../adapters/ito-sqlite/src/open/tests/upgrades/v16.rs),
  [interrupted activation](../../adapters/ito-sqlite/src/open/tests/interruption/v16.rs),
  [alternating direct reads](../../adapters/ito-sqlite/src/checkpoint/tests/retirement/direct/spans.rs),
  [invalidation and repair](../../adapters/ito-sqlite/src/checkpoint/tests/retirement/direct.rs),
  [lost replies](../../adapters/ito-sqlite/src/checkpoint/tests/retirement/direct/commit_result.rs)
  and [authorization and damage](../../adapters/ito-sqlite/src/checkpoint/tests/retirement/direct/validation.rs)
- [Upgrade from v15 and damaged marks](../../adapters/ito-sqlite/src/open/tests/upgrades/v15.rs),
  [kill during v16 activation](../../adapters/ito-sqlite/src/open/tests/interruption/v15.rs)
- [Damaged or newer destination](../../adapters/ito-sqlite/src/open/tests/restore/displaced.rs), [managed restore](../../tests/contracts/libtorrent/profile/restore.rs)
- [Upgrade from v13](../../adapters/ito-sqlite/src/open/tests/upgrades/v13.rs), [metainfo transactions](../../adapters/ito-sqlite/src/commit/tests/sources/metainfo.rs)
- Contracts and crashes across crates: most of `tests/contracts/` and `tests/faults/`
- [Windows permissions, links and lock lifetime](../../tests/platform/windows/sqlite.rs)
- [Upgrade and restore at the Windows path limit](../../adapters/ito-sqlite/src/open/tests/upgrades/windows.rs)
