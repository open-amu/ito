# libtorrent driver

## Entry

- [backend.rs](../../drivers/ito-libtorrent/src/backend.rs) (`Libtorrent::new`, `close`), other registrations: `from_magnet` in [backend/peer.rs](../../drivers/ito-libtorrent/src/backend/peer.rs), `with_trackers`, `with_private_trackers`, `with_proxy` in [registration.rs](../../drivers/ito-libtorrent/src/backend/transfer/network/tracker/registration.rs), `with_discovery`, `with_listener`. After dispatch see [listener replacement](network.md#changing-the-listening-address)
- Host loop: `pump` in [backend/transfer/observation.rs](../../drivers/ito-libtorrent/src/backend/transfer/observation.rs), `transfer_waiter` in [backend/transfer/waiter.rs](../../drivers/ito-libtorrent/src/backend/transfer/waiter.rs)
- Port implementations: `backend/delivery.rs`, `backend/control.rs`, `backend/transfer/*.rs`
- [Registration](../../drivers/ito-libtorrent/src/backend/delivery.rs) inspects the actual envelope independently of
  [host extraction](../../drivers/ito-libtorrent/src/sources/metainfo.rs). Both use the [same file mapping](../../drivers/ito-libtorrent/src/sources/layout.rs).
- [Native order](../../drivers/ito-libtorrent/src/sources/metainfo/paths.rs) binds each
  non-padding name to its slot. [Decode and number](../../drivers/ito-libtorrent/src/sources/names.rs)
  by component. [Strip](../../drivers/ito-libtorrent/src/sources.rs) only a canonical
  encoding label before registration and piece verification.
- Disk: [disk.rs](../../drivers/ito-libtorrent/src/disk.rs), requests served in [backend/transfer/tickets.rs](../../drivers/ito-libtorrent/src/backend/transfer/tickets.rs)
- [Transfer settings](task-management.md) travel with the network action.
  [Installation](../../drivers/ito-libtorrent/src/backend/transfer/network/install.rs)
  checks the previous [route](../../drivers/ito-libtorrent/src/backend/transfer/network/route.rs).
  Compare [preferences](../../drivers/ito-libtorrent/src/backend/transfer/network/preference.rs)
  against the installed selection on first readback. A lost reply permits inspection only.
- The [transfer gate](../../drivers/ito-libtorrent/src/backend/transfer/gate.rs)
  admits a peer sample only for a bound transfer. A tracked sample needs the exact
  verified route. [Delivery](../../crates/ito-profile/src/status/peers.rs)
  rechecks publication, caller and task after the owner call.

## Threads of one registration

| Thread | Does | Talks to |
|---|---|---|
| Owner | All native calls, file transfers, final flushes and audits for one execution | Host calls meet it on a channel without a queue |
| [Windows writeback](../../adapters/ito-fs/src/write_handle/writeback.rs) | Early sync on a separate file object | One outstanding request per writer |
| Disk watcher | Turns a native disk request into an offered owner turn | Never blocks on the owner |
| Native disk worker (C++) | Runs libtorrent disk jobs and hashing | Lends one ticket at a time to the owner |
| Network thread (libtorrent) | Peers, picker, alerts | |

The owner serves disk requests without the host, so a download advances even if the host never
calls `pump`. The host still pumps to observe progress, discovery and pending actions.

## Must not break

- One registration serves one execution and one session epoch. A closed epoch is never reused.
- Registration grants nothing: no binding, no file, no address.
- [Public candidates](../../drivers/ito-libtorrent/src/backend/transfer/network/candidates.rs)
  outlive a withdrawal on one writer. Re-offer only through the guarded
  [transfer start](../../drivers/ito-libtorrent/src/backend/transfer/gate.rs) after current
  readback. Keep accepted batches separate from a busy origin. Inhibit and cool down on failure.
- Only the owner touches the original pins. No lock is held across a native call.
- [Checking transfer files](../../drivers/ito-libtorrent/src/backend/transfer/gate.rs)
  uses the running binding and confirmed choice. Check the original pins before
  flushing and auditing them on the owner. This [audit](../../tests/contracts/libtorrent/reselection/audit.rs)
  grants no transfer, checkpoint or restart authority.
- A [flush ticket](../../drivers/ito-libtorrent/src/backend/transfer/tickets/request.rs) syncs the original
  descriptors even after [folder loss](files.md#missing-task-folder). This grants no further
  I/O or checkpoint. An issued pause can wait for [its original flush](native-bridge.md)
  when the volume is full or the lease cannot be verified. Only native readback confirms it.
  [Pause tests](../../drivers/ito-libtorrent/src/backend/transfer/selection/tests/pause.rs)
  check both the wait and the eventual reply. A denied payload write stays visible
  across polls if that sync succeeds. For an [ordinary request](../../drivers/ito-libtorrent/src/backend/transfer/selection/tests/ordinary.rs)
  preserve a busy or unavailable audit and a denial with a pending lease
  as Unavailable, even on the first flush before selection. The first
  observation and later polls must agree. Preserve [space errors](../decisions/output-space.md)
  even on a checkpoint flush. An unknown cause cannot justify handoff.
  [Interrupted transfer](../../drivers/ito-libtorrent/src/backend/transfer/observation.rs)
  checks the latched failure and the original pins without repeating a write.
  Only the original session can [retire](checkpoint-and-restart.md#retire-one-writer)
  its failed disk worker. A generic native error supplies no such evidence.
  The [owner](../../drivers/ito-libtorrent/src/backend/shutdown.rs) remembers an
  [unreadable piece](../../drivers/ito-libtorrent/src/backend/transfer/selection/tests/ordinary/unreadable.rs)
  on this execution through unsealed retirement. A later successful audit alone cannot identify the cause.
- Drains and host turns consult the same [ticket policy](../../drivers/ito-libtorrent/src/backend/transfer/tickets/policy.rs).
  A [full exchange sync](../../drivers/ito-libtorrent/src/backend/transfer/selection/exchange.rs)
  retains both groups before priorities change. A partial write after installation
  allows only a [separate stop](../../drivers/ito-libtorrent/src/backend/control/stop.rs).
  An outstanding recheck request can wait across both. The queued selection
  polls again even without a disk wakeup. Retiring cancels the request
  before the owner audits and releases the installed group.
- Only a motion that failed before native dispatch can report non-execution.
- [Discovery](../../drivers/ito-libtorrent/src/backend/attachment.rs) and
  [active transfers](../../drivers/ito-libtorrent/src/backend/transfer/retirement.rs) must
  join the native session and release all pins. Only removal and unsealed retirement can
  accept [missing or changed paths](files.md#missing-task-folder). An unavailable audit
  during [final capture](../../drivers/ito-libtorrent/src/backend/transfer/checkpoint/capture.rs)
  leaves the same writer paused for another flush. A [late outage](files.md#missing-task-folder)
  holds the original pins. For a changed path after capture the
  [owner](../../drivers/ito-libtorrent/src/backend/owner/retirement.rs) keeps the closure
  result for explicit retirement. Ordinary `close_writer` still fails on retry.
- [Cancelling a staged copy](../../drivers/ito-libtorrent/src/disk/reselection.rs) restores unchanged routes without a second audit. [A busy stamp](../../drivers/ito-libtorrent/src/disk/tests/reselection/failures.rs) can clear. A [latched writeback failure](../../adapters/ito-fs/src/write_handle/tests/writeback.rs) still blocks every transfer and checkpoint.
- [Coverage](../../drivers/ito-libtorrent/src/disk/write.rs) permits hash reads for blocks this writer
  wrote or submitted from the original pins. For the one paused `Restart::Hashing` piece,
  validate native writes and grant coverage without writing. Hash reads still fetch the pins again.
  Even zeros from a sparse hole have to pass the hash. Seal dirty files and audit all members written since the previous seal.
- [Revoke that exception](../../drivers/ito-libtorrent/src/backend/transfer/selection/tests/restart/exits.rs)
  on Clear even before a poll, on a verdict, either transfer start, resume, direct reselection,
  layout exchange and retirement. A later download of the same piece must reach its destination.
- During a [recheck](../../drivers/ito-libtorrent/src/backend/transfer/checkpoint/restart.rs)
  the owner waits on its own disk observer. Publication wakes all waiters. Bound the wait
  for the last hash result too, since completion need not deliver another ticket.
- The driver sees file identities and offsets, never paths.
- A waiter hint grants nothing. Always observe again after it.
- 8 download sessions per process, separate discovery slots and one reserved seeding slot, metadata up to 100 MiB, alert threshold 1 to 1,024.

## Tests

- [Missing payloads and denied writes](../../tests/contracts/libtorrent/checkpoint/shutdown/deletion.rs), [managed removal and close](../../tests/contracts/libtorrent/profile/deletion.rs)
- [Deleting the contents or moving a running task’s folder](../../tests/contracts/libtorrent/profile/deletion/folder.rs),
  [deletion before magnet metadata arrives](../../tests/contracts/libtorrent_peer/discovery.rs)
- [libtorrent.rs](../../tests/contracts/libtorrent.rs) without peers, [libtorrent_peer.rs](../../tests/contracts/libtorrent_peer.rs) with loopback peers. Both run in `./tools/check.sh native`
