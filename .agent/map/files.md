# Managed files

## Entry

- Port: [files.rs](../../crates/ito-ports/src/files.rs) (`FileRoot`, `ManagedDriver`, `FileStore`), [files/lease.rs](../../crates/ito-ports/src/files/lease.rs), [files/managed.rs](../../crates/ito-ports/src/files/managed.rs) (`ManagedWrite`)
- [PayloadRoot::read_group](../../crates/ito-ports/src/files/payload.rs) returns a [ManagedRead](../../crates/ito-ports/src/files/read.rs) for exact reads under a shared lock.
- [Files](../../crates/ito-runtime/src/files.rs) owns release and [creation](../../crates/ito-runtime/src/files/creation.rs). [Files::playback](../../crates/ito-runtime/src/files/reader.rs) groups verified reads by caller, task and selection. See [export and deletion](export-and-delete.md) for copy authority and custody after release.
- [files/metainfo.rs](../../crates/ito-runtime/src/files/metainfo.rs) loads a live envelope or attaches one trusted extraction to a legacy claim.
- Adapter: [root.rs](../../adapters/ito-fs/src/root.rs) (`Root::register`), [guard.rs](../../adapters/ito-fs/src/guard.rs) (`Drain`, `PayloadGuard`), [Unix test child startup](../../adapters/ito-fs/src/guard/children.rs), [write_handle.rs](../../adapters/ito-fs/src/write_handle.rs), [pin.rs](../../adapters/ito-fs/src/pin.rs), [stamp.rs](../../adapters/ito-fs/src/stamp.rs)
- [`create_private_directory`](../../adapters/ito-fs/src/root.rs) creates the last component for application state or a future root. It uses the same pinned ancestors as registration and leaves the child unsealed. The [fixture](../../tests/src/directory.rs) delegates to this entry on both platforms.
- [Unix root registration](../../adapters/ito-fs/src/os/unix/lineage.rs) owns a separate
  host lock. [Closing a root](../../adapters/ito-fs/src/root/tests.rs) hands off that
  lock even across a fork. Keep ancestor, writer and reader locks independent.
- [os.rs](../../adapters/ito-fs/src/os.rs) selects the backend at compile time. Both recheck names from pinned directories. [Mobile](../decisions/mobile-storage.md) starts at the app-private parent. The [Unix backend](../../adapters/ito-fs/src/os/unix.rs) uses [extended attributes](../../adapters/ito-fs/src/os/unix/attributes.rs).
- The [Windows backend](../../adapters/ito-fs/src/os/windows.rs) uses [relative opens](../../adapters/ito-winfs-sys/src/open.rs), [protected ACLs](../../adapters/ito-winfs-sys/src/privacy.rs), [identity locks](../../adapters/ito-fs/src/os/windows/locks.rs) and [named streams](../../adapters/ito-winfs-sys/src/open/stream.rs). `Root::create_and_register` creates only the last component.
- [Managed paths](../../adapters/ito-fs/src/os/windows/lineage.rs) check [cloud membership](../../adapters/ito-winfs-sys/src/open/cloud.rs)
  once on the pinned parent before creation or on the final directory when opening it.
  [Lock setup](../../adapters/ito-fs/src/os/windows/locks.rs) checks `LocalAppData` before opening
  or creating `Ito\fs-locks`. SQLite checks the [profile parent](../../adapters/ito-sqlite/src/open/file/windows.rs)
  or the [backup destination](../../adapters/ito-sqlite/src/open/backup/windows.rs).
  [Routine audits](../evidence/windows-directory-checks.md) still check each component for reparse points.
- [New Windows artifacts](../../adapters/ito-fs/src/os/windows.rs) use [sparse creation](../../adapters/ito-winfs-sys/src/open/sparse.rs) for payloads and boundaries, before the stamp. The [synchronous call](https://learn.microsoft.com/en-us/windows/win32/api/ioapiset/nf-ioapiset-deviceiocontrol) borrows only the newly created file. Refusal stops preparation. Never convert existing files on open.
- [Renewal cost](../evidence/file-reopen.md) compares the second positioned write with and without invalidation. [Reopen](../../bench/file_io/reopen.rs) verifies the full payload again after detach.
- [Path audits](../../adapters/ito-fs/src/pin.rs) retain the original data pin. Only the temporary Windows member [reopen](../../adapters/ito-fs/src/container.rs) uses [metadata access](../evidence/windows-audit-open.md). The stamp still needs its own data read. Keep initial opens and lock files on their original rights.
- Before [retained reads](selection.md), discard the cached path check
  on the affected payload or boundary pin through [ManagedWrite](../../crates/ito-ports/src/files/managed.rs).
  Wrappers must forward invalidation. [Warm pins](../../tests/platform/roots/payloads/positioned/audit.rs)
  still require the original name on the next read.
- [ito-volume-sys](../../adapters/ito-volume-sys/src/lib.rs) identifies volumes for root registration
  and for the [process lifetime lock](recovery.md#process-lifetime-lock) on Unix.
  [Linux probes](../../adapters/ito-volume-sys/src/linux.rs) report an unavailable ioctl as
  `Unsupported` and preserve [I/O and access errors](../../adapters/ito-volume-sys/src/linux/tests.rs).
  Separately, [disk_identity](../../adapters/ito-volume-sys/src/linux/disk.rs) reads device numbers and
  whole-disk sequences from sysfs for a locked file. Failure to observe the full set returns `None`.
  SQLite alone combines it with the process observation. Root seals never depend on disk sequences.
- Windows directory durability: [flush_directory](../../adapters/ito-winfs-sys/src/directory.rs) borrows the caller's pinned directory. Only the file and SQLite adapters may depend on this crate.
- Storage: [files.rs](../../adapters/ito-sqlite/src/files.rs)

## Owns

Private directories, file identities, exclusive write groups, shared read leases, the drain
lock that gates release, and macOS writeback batching in
[os/unix/transfer/writeback.rs](../../adapters/ito-fs/src/os/unix/transfer/writeback.rs).
On Windows, [positioned writes](../../adapters/ito-fs/src/write_handle/positioned.rs) count
bytes per file. The [writer](../../adapters/ito-fs/src/write_handle/writeback.rs) owns one
lazy worker and at most one extra file, independently opened, verified and locked by the
owner. The [writeback open](../evidence/windows-writeback-open.md) omits data read
access. Only this handle may cross the worker channel. The [pin](../../adapters/ito-fs/src/pin.rs)
checks the original identity on both audit and writeback reopens.

## Visible payloads

Managed [startup](../../crates/ito-profile/src/profile/startup.rs) checks each registered
[root marker](../../adapters/ito-fs/src/root/owner.rs) and [claimed identity](task-management.md) before starting workers.
Keep both root and internal directory pinned. A shared lease survives loss of a task folder.
[Selection preparation](../../adapters/ito-sqlite/src/selection/saved.rs) returns names for
missing IDs and prior reservations. Compare both reads before
[allocation](../../adapters/ito-fs/src/container/saved/allocate.rs).
[Deferred creation](../../adapters/ito-fs/src/container/saved/reservation.rs) requires [confirmation](../../adapters/ito-sqlite/src/selection/saved/materialize.rs) before any write.
Use the internal token for checkpoint equality. Verify the native ID and the stamp for a name.
[Location reads](../../crates/ito-runtime/src/files/metainfo.rs) recheck authority after I/O.
[Rotating handles](../../adapters/ito-fs/src/pin/window.rs) retain the same stamp and identity. Only a new lease may resolve a [rename](../decisions/saved-files.md).
The [complete inventory](../../adapters/ito-fs/src/container/saved/search.rs) before
[replacement](../decisions/replacing-missing-files.md) must resolve each matching file
number. Never treat an unreadable name, object or stamp as proof of absence.
[Directory probes](../../adapters/ito-fs/src/container/saved/tests/search/complete.rs)
also cover a reused number and a second hard link.
[Admission](../../crates/ito-profile/src/coordinator/admission/recheck.rs)
may retain exclusive pins across renewal. Check the current grant after the
[revocation check](../../crates/ito-profile/src/shared/admission.rs) in the write transaction.

## Physical custody for playback

The [reader](../../crates/ito-runtime/src/playback/reader.rs) obtains a store grant before
opening files and rechecks it after acquiring custody. Each reader of a live writer
holds a drain guard while the driver owns the data pins. The physical
[FileRoot::reader](../../adapters/ito-fs/src/reader.rs) can pin one base payload for
inspection. It has no playback authority and cannot read selected files or auxiliaries.

Without a writer, [direct playback](../../crates/ito-runtime/src/playback/direct.rs)
shares one [ReadGroup](../../adapters/ito-fs/src/read_group.rs) across readers.
Retain custody of the entire auxiliary base and the selected payloads read-only. Hold shared
locks against both drain and new writers. The writer lock covers the pinned directory
on [Unix](../../adapters/ito-fs/src/os/unix.rs) and a separate byte of the original
lease on [Windows](../../adapters/ito-fs/src/os/windows/locks.rs). Keep both locks
until all member pins have gone. Closing audits the group and releases it even on
failure. Dropping a physical group releases it without certifying the audit.

Each exact read discards the pin's cached audit. Read selected payloads by file ID and
boundaries by base ordinal using the [shared layout](selection.md#piece-layout).
Clear the entire physical destination on error. A pending root or lease audit cannot
establish member damage. Preserve `Busy` on descriptor pressure. Only whole-piece
verification and a fresh [playback](playback.md) decision can authorize delivery.

## Must not break

- Resolve each component below the trusted starting point from a pinned directory. Links and non-regular files are refused.
- A driver receives the whole verified group or nothing. It never sees a path.
- First registration needs an empty, locally owned, private directory. A partial or foreign seal is never repaired.
- A failed write can change bytes. Revoke coverage. Report `OutputFull` for space or quota exhaustion and `OutcomeUnknown` for other uncertain writes. Never repeat the write on this evidence.
- The [group lease](../../adapters/ito-fs/src/guard.rs) lives outside the task folder.
  Release requires exclusive custody and proof that every writer has stopped, even if the folder is gone.
  During acquisition a failed registered root check means the lease is unavailable.
  Check the manifest token first and the original lock record and identity separately.
- The monotonic [lease](../../crates/ito-runtime/src/playback/lease.rs) lasts 30 seconds from open or the last successful owned copy. Expiry never proves a physical close.
- `request_writeback` only starts writing. It makes no durability promise.
- On Windows a [full batch](../../adapters/ito-fs/src/write_handle/writeback/worker.rs) blocks I/O until the owner drains it. Join before retiring any selection. A lost reply or join leaves the writer uncertain.
- No independent member limit. Base and selected handles share a rotating window (128 desktop or 32 mobile). At most 32 path components, 1,024 path bytes and 128 ancestor directories. On Windows allow 259 UTF-16 units for the whole visible path, including any generated private directory.
- [New names](../../adapters/ito-fs/src/manifest.rs) use a stricter collision check on both platforms. Stored keys and replay inputs retain their original semantics.

Supported today: APFS and journaled HFS+ on macOS, ext4, XFS and Btrfs on Linux,
and local NTFS on Windows x64 MSVC. ReFS remains disabled. See
[windows-scope](../decisions/windows-scope.md) and [volume-levels](../decisions/volume-levels.md).

## Missing task folder

[Container::is_missing](../../adapters/ito-fs/src/container.rs) checks the original root
and group lease before testing the name. A replacement or dangling link still occupies it.
[close_for_retirement](../../adapters/ito-fs/src/write_handle/managed.rs) can report
`ClosedGroup::MissingContainer` or `MissingMember` only after syncing the original
pins and joining any writeback worker. [Displaced pins](../../adapters/ito-fs/src/pin/retirement.rs)
must have no remaining name or retain their private single-link identity. Check every
other base and selected member. A changed identity or extra link rules out both missing
results. [ChangedPaths](../decisions/retire-changed-paths.md) requires a separate check
of the root and lease after a denied path audit. A sync, join or lease failure rules out all three.

[GroupClosure](../../crates/ito-ports/src/files/managed.rs) can keep the pins for
a [new sync after space exhaustion](../decisions/output-space.md). Audit only
after sync and writeback shutdown succeed. The [final audit](../../adapters/ito-fs/src/write_handle/retirement.rs)
checks all members before classifying a missing or changed path. A [busy audit,
different root or replaced lease](../../adapters/ito-fs/tests/pending_audits.rs) can
delay both installed and unused groups. `is_lease_pending` can only defer work.
The [retiring owner](../../drivers/ito-libtorrent/src/backend/transfer/retirement.rs)
retries that same group with [backoff](../../drivers/ito-libtorrent/src/backend/transfer/retirement/tests.rs)
independent of gateway cleanup. Its consuming close reports the failure if the root stays away.
[Lock checks](../../tests/contracts/libtorrent/checkpoint/shutdown/flush.rs) cover a late outage.

## Tests

- [Shared readers and writer exclusion](../../tests/platform/roots/payloads/read.rs), [audit outages](../../adapters/ito-fs/tests/pending_audits.rs) and [late delivery](../../tests/contracts/libtorrent/playback/direct/custody.rs)
- [Reader close and revocation](../../tests/contracts/selection/windows/leases.rs), [physical release](../../tests/contracts/files/leases.rs) and [forced exit with an open lease](../../tests/faults/checkpoint/closing/lease.rs)
- [Folder loss, replacement and lease checks](../../tests/contracts/files/folder.rs)
- [files.rs](../../tests/contracts/files.rs), [platform/roots.rs](../../tests/platform/roots.rs), [platform/survivor.rs](../../tests/platform/survivor.rs)
- Crash: [managed.rs](../../tests/faults/managed.rs), [restart/groups.rs](../../tests/faults/restart/groups.rs)
- Unix format compatibility: [v1_unix_records.rs](../../adapters/ito-fs/tests/v1_unix_records.rs) checks the original bytes independently of the reader.
- Replay after stricter checks: [legacy requests](../../tests/contracts/files/legacy.rs) exercise plain and sourced receipts.
- [Sparse file checks](../../tests/platform/windows/sparse.rs) cover both creation paths. A [running checkpoint](../../tests/contracts/libtorrent/checkpoint/running.rs) keeps a hole out of playback until verified.
- [Worker lifecycle](../../adapters/ito-fs/src/write_handle/writeback/tests.rs), [injected sync errors](../../adapters/ito-fs/src/write_handle/tests/writeback.rs) and [exclusive reopen on NTFS](../../tests/platform/windows/writeback.rs)
- Windows: [platform contracts](../../tests/platform/windows.rs), [directory tests](../../adapters/ito-winfs-sys/src/directory/tests.rs) and [relative opens](../../adapters/ito-winfs-sys/src/open/tests.rs)
- [Creation under an unmarked sync parent and retry](../../tests/platform/windows/sync.rs) use a [temporary sync root](../../tools/windows/sync_root.py).
