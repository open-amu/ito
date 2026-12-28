# libtorrent driver

## Entry

- [backend.rs](../../drivers/ito-libtorrent/src/backend.rs) (`Libtorrent::new`, `close`), other registrations: `from_magnet` in [backend/peer.rs](../../drivers/ito-libtorrent/src/backend/peer.rs), `with_trackers`, `with_private_trackers`, `with_proxy` in [registration.rs](../../drivers/ito-libtorrent/src/backend/transfer/network/tracker/registration.rs), `with_discovery`, `with_listener`
- Host loop: `pump` in [backend/transfer/observation.rs](../../drivers/ito-libtorrent/src/backend/transfer/observation.rs), `transfer_waiter` in [backend/transfer/waiter.rs](../../drivers/ito-libtorrent/src/backend/transfer/waiter.rs)
- Port implementations: `backend/delivery.rs`, `backend/control.rs`, `backend/transfer/*.rs`
- [Registration](../../drivers/ito-libtorrent/src/backend/delivery.rs) inspects the actual envelope independently of
  [host extraction](../../drivers/ito-libtorrent/src/sources/metainfo.rs). Both use the [same file mapping](../../drivers/ito-libtorrent/src/sources/layout.rs).
- Disk: [disk.rs](../../drivers/ito-libtorrent/src/disk.rs), requests served in [backend/transfer/tickets.rs](../../drivers/ito-libtorrent/src/backend/transfer/tickets.rs)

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
- Only the owner touches the original pins. No lock is held across a native call.
- A [flush ticket](../../drivers/ito-libtorrent/src/backend/transfer/tickets.rs) syncs the original
  descriptors. The next access, a checkpoint and ordinary closure still need path verification.
  With a verified base, a denied payload operation stays visible until [retirement](../../drivers/ito-libtorrent/src/backend/transfer/retirement.rs).
  Only a motion that failed before native dispatch can report non-execution.
- [Cancelling a staged copy](../../drivers/ito-libtorrent/src/disk/reselection.rs) restores unchanged routes without a second audit. [A busy stamp](../../drivers/ito-libtorrent/src/disk/tests/reselection/failures.rs) can clear. A [latched writeback failure](../../adapters/ito-fs/src/write_handle/tests/writeback.rs) still blocks every transfer and checkpoint.
- Only blocks transferred by this writer count as covered. A sparse hole reads as zero and proves nothing.
- The driver sees file identities and offsets, never paths.
- A waiter hint grants nothing. Always observe again after it.
- 8 sessions per process, metadata up to 4 MiB, alert threshold 1 to 1,024.

## Tests

- [Missing payloads and denied writes](../../tests/contracts/libtorrent/checkpoint/shutdown/deletion.rs), [managed removal and close](../../tests/contracts/libtorrent/profile/deletion.rs)
- [libtorrent.rs](../../tests/contracts/libtorrent.rs) without peers, [libtorrent_peer.rs](../../tests/contracts/libtorrent_peer.rs) with loopback peers. Both run in `./tools/check.sh native`
