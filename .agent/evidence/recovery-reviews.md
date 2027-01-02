# Managed exit and restore checks

2026-12-30, macOS arm64, local debug changes starting at d6f0dab7.
[Decision and scope](../decisions/recovery-reviews.md). Four native
restore contracts, one public caller, one filesystem inventory case,
64 SQLite process lock, restore and v16 upgrade cases and an additional
SQLite inventory boundary case passed. SQLite and filesystem adapter
Clippy passed with warnings denied. A subsequent three-case exit run
also covered the new release transaction check below.

## Restore

- [Damaged original](../../tests/contracts/libtorrent/profile/restore.rs)
  initially accepted an empty host survey. The restored profile now gives
  no review. The old main and journal remain byte-for-byte intact.
  [Public data](../../crates/ito-profile/tests/host.rs) cannot replace evidence.
- [Clean handoff](../../adapters/ito-sqlite/src/process_lock/tests.rs)
  produced a stable question in one opening. Cancelled startup, missing
  original, ordinary access, a copied lock, wrong history and reopening gave
  no usable inventory. The [reader](../../adapters/ito-sqlite/src/open/restore/inventory/tests.rs)
  accepted 1,024 historical generations with 1 MiB of variable allocations.
  One more comparison byte or one more generation refused the entire list.
- Read an independent session from the backup. Added another task afterwards.
  Verified the separate task sets, original session and retained later file.
  Rejected changed history, nonce, session list, later task list, watermark
  and an unexpected directory. Verified the exact review once. Re-adding
  the later application key preserved the original file and used a new path.
  [Leases and stamps](../../adapters/ito-fs/src/root/tests.rs) were rechecked.
- [Killed the host](../../tests/faults/profile/restore.rs) before or after
  verification. Each of two reopens retained the matching verified flag,
  freeze, claim and event totals. A backup with a live binding stayed frozen
  after a later clean removal, restore and kill. The original claim survived.

## Exit

- [Prior holder](../../adapters/ito-sqlite/src/process_lock/file/tests/reopen/review.rs)
  first lacked the review API. Only the initial observation was forced
  inconclusive. A real child that had lost its descriptor still refused
  confirmation. Killing a different fixture's holder permitted confirmation.
  Replaced grant, foreign principal, changed nonce or PID and duplicate
  reply could never publish proof. A substituted revision after insert
  initially succeeded. Rechecking the full task, authority and accepted row
  now rolls back the change and preserves the unanswered question.
- Killed the confirming process just before and just after commit. Two
  reopens per cut saw zero or one diagnostic as appropriate, one held
  binding and no transferable proof.
- [Release after exit](../../adapters/ito-sqlite/src/process_lock/file/tests/reopen/review/release.rs)
  killed a bound child and removed its task. The earlier question became
  stale. The registered successor at epoch nine could obtain no exit
  before confirmation. Afterwards a shared file lock still blocked the
  drain. With exclusive custody the SQLite release transaction removed
  both claims, deactivated the binding and added one revision and event.
  Two reopens preserved the bytes, tombstone, diagnostic, two receipts,
  one create attempt and unanswered stop. The test uses a private file
  root with fixture identities and a registered stand-in for the successor.
- [Upgrade rollback](../../adapters/ito-sqlite/src/open/tests/upgrades/v16.rs)
  used a conflicting trigger on principals because earlier migrations
  replace tasks and operations. Original and backup stayed at v16. Two
  successful opens after repair retained the events and no fabricated proof.

No physical detach, second device or Windows machine in these runs. No
claim of recovery from arbitrary backups, hidden PIDs or damaged marks.
