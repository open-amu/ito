# Native bridge

## Entry

- C ABI: [ito_lt.h](../../native/ito-lt-sys/include/ito_lt.h), [ito_discovery.h](../../native/ito-lt-sys/include/ito_discovery.h), [ito_pex.h](../../native/ito-lt-sys/include/ito_pex.h)
- Rust side: [lib.rs](../../native/ito-lt-sys/src/lib.rs), raw calls only in [ffi.rs](../../native/ito-lt-sys/src/ffi.rs) and its children
- Session of one torrent: [torrent/owner.hpp](../../native/ito-lt-sys/cpp/torrent/owner.hpp), exports in [torrent/api.cpp](../../native/ito-lt-sys/cpp/torrent/api.cpp)
- [Metainfo inspection](../../native/ito-lt-sys/src/torrent/metainfo.rs) returns full hashes and file slots without a session.
  Share [layout validation](../../native/ito-lt-sys/cpp/torrent/policy.hpp) with loading and check output ranges before copying.
  On Unix keep the required save path absolute so loading a reserved slot
  [needs no working directory](../../native/ito-lt-sys/tests/admission.rs).
  The [managed disk](../../native/ito-lt-sys/cpp/disk/interface.cpp) uses the
  layout and the host's handles. The placeholder grants no filesystem access.
- [Members](../../native/ito-lt-sys/cpp/torrent/members.hpp) retains original privacy and hidden link slots.
  ABI 29 negotiates actual layout width. Compare [every priority page](../../native/ito-lt-sys/tests/native/torrent/pages.hpp)
  before returning a complete observation to storage. Never use an address inside info.
- [Read-only experiment](../../native/ito-lt-sys/probe/seeding/session.cpp) owns the reserved
  role in an isolated executable. Its [storage table](../../native/ito-lt-sys/probe/seeding/disk.cpp)
  correlates each callback with a grant. Keep it outside the product archives.
- Managed disk: [disk/disk.hpp](../../native/ito-lt-sys/cpp/disk/disk.hpp), [disk/jobs.hpp](../../native/ito-lt-sys/cpp/disk/jobs.hpp), [disk/exchange.hpp](../../native/ito-lt-sys/cpp/disk/exchange.hpp), [disk/hash_buffers.hpp](../../native/ito-lt-sys/cpp/disk/hash_buffers.hpp)
- Build: [build.rs](../../native/ito-lt-sys/build.rs), [CMakeLists.txt](../../native/ito-lt-sys/CMakeLists.txt), pinned inputs in [sources.lock](../../native/ito-lt-sys/sources.lock)

libtorrent is a submodule at `native/ito-lt-sys/vendor/libtorrent`, v2.0.16. Never edit it. Two
build-time patches come from [handshake_source.py](../../tools/native/handshake_source.py) and
[peer_source.py](../../tools/native/peer_source.py), and the DHT guard from
[dht_source.py](../../tools/native/dht_source.py) and [transaction checks](../../tools/native/dht_transactions.py).
Reject stale observers before dispatch, routing table updates and IP votes.
Linux v2 leaf hashing calls back into Rust
through [leaf.rs](../../native/ito-lt-sys/src/leaf.rs).

On x64 Windows [BridgeOptions.cmake](../../native/ito-lt-sys/cmake/BridgeOptions.cmake)
sets a single SDK level and DLL runtime before adding upstream. The discovery generator
also removes two IPv6 protection overrides on Windows. The [UDP test](../../native/ito-lt-sys/tests/native/ipv6_protection.cpp)
compares the socket to the system default. The disk peer selects [Windows handles](../../native/ito-lt-sys/probe/disk/windows.cpp)
or [Unix descriptors](../../native/ito-lt-sys/probe/disk/posix.cpp) at build time.
The [Windows transport check](../../native/ito-lt-sys/tests/native/transport/exclusive.hpp)
holds the listener state across a same-user child probe with no inherited
sockets. Require both refusal and successful rebind on the original port.
The [Windows loopback helper](../../native/ito-lt-sys/cpp/torrent/loopback/port.hpp)
checks a TCP and UDP pair for each test listener. Keep public routes separate.

[FindBoost.cmake](../../native/ito-lt-sys/cmake/FindBoost.cmake) adds one
[generated Asio header](../../tools/native/asio_source.py) ahead of pinned Boost.
Check the [socket lifetime](../decisions/listener-replacement.md) on Unix.
Check the [search order and Make dependencies](../../tools/native/asio_build.py)
or [Ninja dependencies](../../tools/native/windows_build.py) for libraries and tests.
Darwin marks descriptors before return, with a window for a concurrent fork. The [inheritance test](../../native/ito-lt-sys/tests/native/transport/inheritance.hpp)
holds a child open across parent close, rebind and peer EOF. For adapter and
membership ownership see [network](network.md#windows-listeners).

## When writes reach storage

[Session startup](../../native/ito-lt-sys/cpp/session/offline.hpp) selects
`enable_os_cache` for every platform. Ordinary piece verification reads back
the bytes without asking for a synchronous group flush. The [disk bridge](../../native/ito-lt-sys/cpp/disk/transfer.cpp)
still honors explicit `flush_piece` requests. [Checkpoint capture](../../drivers/ito-libtorrent/src/backend/transfer/checkpoint/capture.rs)
flushes before recording possession. [File release and stop](../../native/ito-lt-sys/cpp/disk/interface.cpp)
use their own fences. A successful hash alone does not establish durability.

See the [live setting](../../native/ito-lt-sys/tests/native/session/alerts.hpp)
and [partial download followed by pause](../../native/ito-lt-sys/tests/native/torrent/write_cache.hpp).

## When a peer has to stop reading

The [peer projection](../../tools/native/peer_source.py) checks the
[managed disk](../../native/ito-lt-sys/cpp/disk/interface.hpp) before arming
the socket, extending a read and advancing the next message. A single
receive may include many short v2 file tails. Only the current message
can finish after it crosses the write and hash watermark.

[DownloadPressure](../../native/ito-lt-sys/cpp/disk/pressure.hpp) keeps
at most one weak entry per peer, bounded by the write credits. A parked
suffix stays in the peer's buffer with the read still marked outstanding.
Return from a reentrant setup before any buffer reservation or bandwidth
query when the parser has unread bytes. Both require a normalized buffer.
When the last write or hash callback returns, detach the waiters first.
Each surviving peer checks pressure again. A previous disk notification
and resumption of the buffered input are separate obligations. Closing
discards both. See [receive checks](../evidence/receive-pressure.md).

## Must not break

- Session-free [metainfo](../../native/ito-lt-sys/cpp/torrent/metainfo.cpp) returns a v2 root per slot.
  [Piece verification](../../native/ito-lt-sys/src/ffi/torrent/metainfo.rs) accepts at most one whole logical piece.
  The [MSVC map](../../tools/native/pe.py) requires both entries in the metainfo object.
  It opens no session and establishes no possession.
- [Slots](../../native/ito-lt-sys/cpp/session/slots.hpp) derives the index width from the
  [download limit](../../limits/bt_session_slots.inc). Decode before checking the role's
  capacity, generation and admission phase. See [session roles](../decisions/session-slots.md).
- ABI 29 changes in `ito_lt.h` and [abi.rs](../../native/ito-lt-sys/src/abi.rs) together, with struct sizes checked on both sides. A mismatched build refuses to open.
- [Preference calls](../../native/ito-lt-sys/src/torrent/preferences.rs) accept one flag per
  slot. The [picker](../../native/ito-lt-sys/cpp/torrent/preferences.hpp) takes the highest
  selected rank on shared pieces, preserves playback deadlines and verifies missing pieces
  on the network thread. Restore the session's original picker settings when cleared.
- [Peer samples](../../native/ito-lt-sys/src/torrent/swarm.rs) include only completed
  [handshakes](../../native/ito-lt-sys/cpp/torrent/swarm.cpp) on the live transport.
  The [peer page](../../native/ito-lt-sys/cpp/torrent/connected_peers.hpp) rejects overflow before copying. The [roster](../../native/ito-lt-sys/cpp/torrent/tracker/roster.hpp) spans more than one candidate batch.
  See [transfer checks](../evidence/task-transfer.md) for limits and shutdown.
- The [fixed tables](../../native/ito-lt-sys/cpp/session/process.hpp) stay in
  process storage. No static destructor may join a session behind the
  [closer](../../native/ito-lt-sys/cpp/session/slots.hpp). An abandoned
  process supplies no clean shutdown proof. See [exit checks](../evidence/shared-discovery.md#process-exit).
- No C++ exception crosses the ABI. No pointer outlives its call.
- Both transport setups must finish their synchronous worker checks
  before [startup alerts](../../native/ito-lt-sys/cpp/torrent/observations.hpp)
  are read. On failure or a lost batch, join the empty worker and return
  its [slot](../../native/ito-lt-sys/cpp/session/slots.hpp) without publishing a handle.
- One disk ticket is lent at a time. [Pause](../../native/ito-lt-sys/src/torrent/disk.rs)
  can defer only a data-free flush. A paused recheck can also defer its own
  read or write. The same transfer block holds the original write bytes.
  Clear it before each read. Poll again without waiting for another signal.
  Cancelling revokes the ticket and joins the worker before buffers die.
  [Refusing an upload](../../native/ito-lt-sys/tests/native/disk/upload.hpp) revokes the grant before
  answering the ticket. A cancelled read under that old grant cannot diagnose damage.
- A piece counts only after it was read back through the managed descriptor and hashed. See [reads-through-own-handles](../decisions/reads-through-own-handles.md).
- Check [job credits](../../native/ito-lt-sys/cpp/disk/budget.hpp) before the picker writes.
  Preserve 1,024 peer writes, 1,024 hashes, 519 read blocks and 1,024 flushes.
  A single offline [piece submission](../../native/ito-lt-sys/cpp/torrent/ingest.hpp) reserves the whole piece.
  On an idle disk without peers, allow enough credits for all its blocks even above the regular write ceiling.
  See [limits and measurements](../evidence/import-limits.md).
  The [receive limit](../../native/ito-lt-sys/cpp/torrent/receive.hpp) uses the
  64 outstanding writes and hashes independently of the connection count.
- `seed_mode` counts unverified pieces as present. Never treat it as possession.
- One process links exactly one libtorrent. The build audits symbols and flags.

The [DHT grant table](../../native/ito-lt-sys/cpp/discovery/grants.hpp) bounds
active keys separately from outstanding traversals. Check the generated
[announcement dispatch](../../tools/native/dht_source.py) and
[RPC lifetime](../../tools/native/dht_transactions.py) together when updating libtorrent.

## Tests

- [native/ito-lt-sys/tests/](../../native/ito-lt-sys/tests) for Rust, [tests/native/](../../native/ito-lt-sys/tests/native) for CTest
- [Deferred flush, cancellation and non-repeatable writes](../../native/ito-lt-sys/tests/waiter.rs)
- [Deferred recheck data and cancellation](../../native/ito-lt-sys/tests/waiter/recheck.rs)
- Experiments and measurement programs: [probe/](../../native/ito-lt-sys/probe)
