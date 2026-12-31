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

## Renewal during recovery

On 4eace178 the [Linux debug](https://github.com/open-amu/ito/actions/runs/52888179280/job/163733511320)
and [Windows release](https://github.com/open-amu/ito/actions/runs/52888179280/job/163733511366)
jobs observed `b(2)` instead of `b(1)` in the same termination test.
The isolated Linux arm64 release reproduction failed on the first trial.
An ordinary client obtained on reopen supersedes the previous grant.
A coordinator already inspecting the group could then lose publication
and leave its unclaimed first candidate behind. No trace identifies the
specific instruction ordering on the hosted machines.

- The [managed probes](../../crates/ito-profile/src/coordinator/tests/recheck.rs)
  initially saw `x(2)` after two renewals. Resolving the owner on each
  retry alone wrongly published `x(1)` after an explicit revoke and
  immediate reauthorization. Invalidate this one pending group on revoke.
  An unrelated revocation does not invalidate it.
- [Publication probes](../../crates/ito-profile/src/coordinator/admission/tests.rs)
  first lost the lease between grant lookup and commit. Renewing while
  substituting a different file then retained invalid pins. A lost pin
  now invalidates the plan before the grant change can lead to a retry.
  The original and unrelated scopes remain unauthorized.
- macOS arm64 debug passed all 12 admission and recheck probes, 13 SQLite
  replacement cases and the original process cuts. Substitution behind
  a live pin was exercised on Unix. No schema or wait policy changed.
- With these changes the unchanged termination test passed 12 consecutive
  trials on the isolated Linux arm64 Btrfs release build. Both reopens
  retained the one replacement at every supported interruption point.
