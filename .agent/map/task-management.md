# Task management

## Entry

- [Profile options](../../crates/ito-profile/src/options/roots.rs)
  use [bounded names](../../crates/ito-profile/src/options/roots/paths.rs) at [startup](../../crates/ito-profile/src/profile/startup.rs).
  [Add](../../crates/ito-profile/src/client/add.rs) chooses a registered root.
  [Manifest headers and active claims](../../adapters/ito-sqlite/src/files/roots.rs)
  identify it independently of the configured order.
  [Restore inspection](../../adapters/ito-sqlite/src/open/restore/displaced.rs)
  checks that the main file contains all declared pages before SQLite
  replays journals. Readable claims still constrain replacement.
- [TaskEdit](../../crates/ito-profile/src/client/edit.rs) resolves file IDs or
  [tracker input](../../crates/ito-profile/src/client/trackers.rs) for one
  [accepted command](commands.md). [Submission](../../crates/ito-profile/src/client/edit/submit.rs)
  reserves metainfo space across source preparation and acceptance.
- [Queue rank](../../adapters/ito-sqlite/src/projection/queue.rs) feeds
  [bounded admission](../../crates/ito-profile/src/coordinator/queue.rs).
  [Settings](../../adapters/ito-sqlite/src/projection/settings.rs) belong
  to the control version of each delivery and network action.
  [Continuity](../../adapters/ito-sqlite/src/projection/settings/continuous.rs)
  gives the earliest version eligible for a fresh transport check.
- [Network decisions](../../crates/ito-engine/src/network.rs) and
  [route observation](../../crates/ito-profile/src/session/network.rs)
  use the same ceilings. The [driver](../../drivers/ito-libtorrent/src/backend/transfer/network.rs)
  checks the physical installation and [preference](../../drivers/ito-libtorrent/src/backend/transfer/network/preference.rs).
- Read [trackers](../../crates/ito-profile/src/status/trackers.rs) through
  [authenticated sources](sources-and-trackers.md). Read [peers](../../crates/ito-profile/src/status/peers.rs)
  through the live registration. Discard both observations if authorization changes.

## Must not break

- Missing, busy or mismatched claimed roots cannot silently use the
  default. A replacement cannot consume clean exit evidence. Resolve
  each manifest token before touching files, including after a restore.
- Authorization covers both task and queue anchor. Compare the last
  move across pages and again before reservation. Never take a running
  writer's place just because a later command got a better rank.
- Recheck an edit in the SQLite write transaction. Preserve the original operand and
  version for replay. A duplicate cannot move a task a second time or
  remove the tracker that shifted into a vacated slot.
- Keep requests and probes bounded. An edit never enables a disabled
  route, changes wanted membership or transfers an earlier upload grant.
  Recheck the physical settings before publication even for a retained
  installation. A failed observation still forces withdrawal.
- Keep the key operation outside the task edit, then recheck authorization,
  execution, version, download, release, freeze and announcement work. Preserve
  the original creation replay and the minimum interval across renumbering.

## Tests and evidence

- [Managed roots, edits and queue checks](../evidence/task-management.md)
- [Ownership choices](../decisions/task-management.md)
- [Default changes and registration](../../crates/ito-profile/src/profile/tests/roots.rs)
  and [restore across roots](../../crates/ito-profile/src/profile/tests/roots/recovery.rs)
- [Ranking across pages](../../crates/ito-profile/src/coordinator/queue/tests/edits.rs)
  and [vacancies after reopen](../../crates/ito-profile/src/coordinator/queue/tests/managed.rs)
- [Limits and preference interrupted before dispatch](../../crates/ito-profile/src/client/edit/tests/interruption.rs)
- [Tracker validation](../evidence/tracker-edits.md) and
  [replay and process interruption](../evidence/task-sources.md)
- [File order, connections and limits](../evidence/task-transfer.md)
  and [verified transport continuity](../evidence/transfer-continuity.md)
