# Missing selected files during a voluntary check

2026-12-30. macOS arm64, isolated temporary stores and roots. Debug changes
over 7d365c30. See the [decision](../decisions/replacing-missing-files.md).

## Initial failures and controls

- The [physical lease tests](../../adapters/ito-fs/src/container/saved/tests/replacement.rs)
  initially failed to compile because a drain could not replace a missing
  member. A later test substituted a second stamped sibling directory. The
  first implementation created a file there. After recording the parent
  token the same operation returns `Unauthorized` and creates nothing.
  An intact unnamed group initially returned `InvalidPlan`. Inspection now
  accepts its existing pins and never recreates a missing private member.
- Eighteen saved-file tests passed. They include exclusion by another reader,
  writer and drain attempts against held pins, unchanged siblings, an old
  object returning, an occupied spelling and an uncommitted candidate.
  [Directory controls](../../adapters/ito-fs/src/container/saved/tests/search.rs)
  verify independent stamps after inode reuse. Entry 4,096 can supply a match.
  The next entry cannot authorize a replacement.
- The first [SQLite probe](../../adapters/ito-sqlite/src/commit/tests/sources/metainfo/names/saved/replacement.rs)
  failed with `no such column: object_token`. Eight targeted SQLite tests
  passed, including replacement, damage and a competing principal's add.
  They cover a rejected unsent choice after retirement, a stale or altered
  group, a superseded grant, suppressed second update, one committed revision
  across duplicate submissions, and an unselected reservation after inode reuse.

## Separate owners

The [forced termination test](../../tests/faults/profile/recheck.rs) holds an
independent group reservation for the first cut and prevents dispatch with
a database trigger for the second. On a volume with process exit proof the
third owner commits its scan while the caller still holds the original list.
The supervisor kills the owner at each barrier, inspects the database and
directory before recovery, then reopens twice.

There is one task and claim, two control versions and receipts, one replacement
at revision three and one paused scan. Both fresh lists report the same choice
and zero verified bytes. The new stamp survives the second open. The original
file outside its directory and the stranger at its prior spelling retain
their bytes. This checks process loss. It does not simulate power failure,
disk removal or a physical Windows volume.
