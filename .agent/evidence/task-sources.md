# Tracker storage, creation replay and network authority

2027-01-01, macOS arm64, local debug changes based on `3318c3a0`.
The [SQLite tests](../../adapters/ito-sqlite/src/sources/trackers/tests.rs)
use fresh profiles with a managed file claim, admitted metainfo and opaque
test envelopes. The [fixture](../../adapters/ito-sqlite/src/sources/trackers/tests/fixture.rs)
installs a control receipt inside the writer to exercise the interval
between accepting a setting and appending its event.

## First failures

The original [key check](../../adapters/ito-sqlite/src/keys.rs) returned true
on a [history](../../adapters/ito-sqlite/src/keys/tests.rs) with no creation or
metadata sources, one nonempty replacement and a later clear. A delayed key
publication could still claim a new replay key. The retained nonempty edit
now disqualifies that history, even after its ciphertext is gone.
The check also rejects current ciphertext with no retained nonempty edit.

The first Rust build failed with E0425 for `sources::edit_trackers`.
After the reader and writer passed their local checks, reopening still
allowed a same-length change to the stored ciphertext. The
[startup case](../../adapters/ito-sqlite/src/sources/trackers/tests/damage.rs)
passed when [settings validation](../../adapters/ito-sqlite/src/projection/settings/validate.rs)
checked the receipt inventory and the current attachment on open.

## Registration during an edit

On Windows release, [53158917743](https://github.com/open-amu/ito/actions/runs/53158917743)
timed out waiting for a key request. On macOS arm64, 150 unforced
runs passed. Holding the real registration read across the next
[proposal](../../crates/ito-profile/src/client/trackers/tests.rs) reproduced
an early `Storage(Busy)` at the same control version. The test helper had
bypassed the managed admission wait. Its sender was still in the key
provider, so the receiver could only time out.

The regression holds the registration budget until it sees the refusal.
It first failed waiting for that signal. Waiting for admission alone
passed all 13 tracker tests and 24 repeated runs of the forced overlap.
Revocation, stale control, late key errors and shutdown still inspect
the first result after admission. Production already waits in
[`configure_task`](../../crates/ito-profile/src/client/edit/submit.rs).

## Results

The following command passed 13 tests in 6.37 seconds including the
orphaned ciphertext and process interruption cases. The elapsed time
includes profile setup, reopening and cleanup.

```sh
cargo test --offline --locked -p ito-sqlite --lib -- sources::trackers keys::tests::clearing
```

- Replacing, clearing and replacing again kept the creation tag and roles
  available to a repeated add. The clear survived reopening. An earlier
  receipt could not reinstall a batch.
- The largest replacement held 128 entries of 4,352 bytes each. The reader
  returned the same ordered entries after restart. The [writer](../../adapters/ito-sqlite/src/sources/trackers/edit.rs)
  compared the stored bytes one row at a time. Changing the owner, source,
  batch tag or non-tracker role order rolled back the transaction.
- Closing an uncommitted connection after replacing the rows and before the
  event made the previous set visible at startup. A suppressed insert or
  delete also rolled back. A successful file release left no readable
  envelopes in either set. The creation replay still matched.
- Two [interruption cases](../../adapters/ito-sqlite/src/sources/trackers/tests/interruption.rs)
  killed a child writer with a populated WAL, once before and once after
  committing the clear. Both cases reopened twice. Only the committed
  clear had a new receipt, event, empty marker and no current ciphertext.
  The uncommitted clear retained the previous edited set on both opens.
- [SQL guards](../../adapters/ito-sqlite/migrations/054_tracker_edits.sql)
  refused updates, deletes, extra rows and `INSERT OR REPLACE`.
  With triggers disabled on a separate test connection, wrong ordinals,
  owners, versions, tiers, digests, missing rows and damaged ciphertext
  failed checks. Reopening refused both a missing clear marker and a
  same-length ciphertext change.

## Network authority after a task edit

2027-01-01, macOS arm64, debug. An isolated workspace based on
`98a52e2b` included the local transfer projection and migration.
The [12 tests](../../adapters/ito-sqlite/src/projection/settings/continuous/tests.rs)
passed in 5.80 seconds. They use an in-memory database, the actual
migrations and a [bound writer](../../adapters/ito-sqlite/src/projection/settings/continuous/tests/fixture.rs).
They exercise the storage layer independently of managed command admission.

```sh
cargo test --offline --locked -p ito-sqlite --lib -- projection::settings::continuous
```

The first run read `None` for control version 3 instead of `Some(2)`.
The previous guard rejected an unchanged transport after a queue move
with SQLite constraint 1811, `preparation widened the network`.
The [read path](../../adapters/ito-sqlite/src/projection/settings/continuous.rs)
and the write guard now look up the last command outside the uninterrupted
sequence of queue, ceiling and preference edits. The lookup took the same
number of SQLite virtual machine steps after one and 65 consecutive moves,
with zero full-scan steps. Reading the first move after a later tracker
change gave the original result.

Only a new preparation with the same published range crossed this sequence.
Pause followed by resume, reselection, recheck, upload policy or tracker
changes and lower limits all required withdrawal. A pending or unpublished
grant, a changed network context, a late activation, a stale reply and a
duplicate confirmation failed the guard.

The first [ceiling tests](../../adapters/ito-sqlite/src/projection/settings/continuous/tests/limits.rs)
found three invalid updates that each changed one row. Restoring the
original limit before the worker ran hid an intervening reduction. A
fresh activation could exceed a task limit within the profile share.
An old readback could still confirm its original sequence after another edit.
The historical lower bound was 2 where the test required 3.

The lookup now also stops at the penultimate ceiling edit. It took the
same number of virtual machine steps after two and 66 ceiling edits,
both with zero full-scan steps. A fresh activation checked connections,
download and upload separately. Once confirmed, the grant survived a
subsequent move. An intervening edit blocked confirmation but still
allowed invalidation and closure. Progress alone allowed confirmation.

Before adding the 66-edit case, the following 56 checks passed in 63.51
seconds, including v16 upgrades and the network session tests.

```sh
cargo test --offline --locked -p ito-sqlite --lib -- projection::settings::continuous network::session::tests open::tests::upgrades::v16
```

The writer confirmed file 11, recorded a preference, then refused a
replacement selecting file 12. The replacement cleared the preference at
acceptance. Refusal restored the earlier membership without reviving
the slot preference. The earlier version still read back the original
preference. Removing the selection receipt initially let the old preference
reappear. The [version lookup](../../adapters/ito-sqlite/src/projection/settings.rs)
now requires the exact receipt and returns `Corrupt` if it is missing.

## Scope

The [row checks](../../adapters/ito-sqlite/src/sources/trackers.rs) detect
storage damage. Only the vault authenticates the sealed sources. The tests
exercise process termination, SQLite rollback and ordinary restart. They
do not exercise power loss, vault hardware, announcement delivery or private
tracker policy. [Peer observations](task-transfer.md#on-demand-peer-observations)
have separate native and managed coverage.

## Appending the command constraints

On 2027-01-01 CI 53156054457 refused the edit to script 048 in `6e0d59b5`.
The integration base was `66ca0fcc`. The [new rollback test](../../adapters/ito-sqlite/src/open/tests/upgrades/v16.rs)
also failed because opening the store succeeded despite a deliberate
trigger collision. [Script 051](../../adapters/ito-sqlite/migrations/051_task_commands.sql)
extends both kind checks, keeping old operations, sequence and events.
The collision leaves the original and backup at v16. Removing it allows
two opens and a clean foreign key check. On macOS arm64, 29 debug tests
covering upgrades, catalog, progress and sharing events passed in 44.73 s.
All 54 digests passed. Reproduce the additional base comparison using
`git diff --exit-code --no-renames --diff-filter=MDT 66ca0fcc HEAD -- adapters/ito-sqlite/migrations/`.
