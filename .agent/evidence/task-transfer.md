# File order, connected peers and task limits

2027-01-01, macOS arm64, native debug workspace, libtorrent 2.0.16.
Bridge and driver checks used local changes on `3318c3a0` with selection
encoding from `9045868a`. Except for the isolated transfer measurement,
times cover whole test invocations.

## File order

The first Rust build failed with E0599 for `TorrentSession::prefer_files`
and `inspect_preferences`. After adding the methods, the [reset test](../../native/ito-lt-sys/tests/preferences.rs)
still returned `Err(Failed)` instead of `Ok(true)` for ordinary order after
selecting the same files again. The pinned picker keeps ranks on
`force_recheck` and skips rebuilding them for an unchanged file mask.
The [owner](../../native/ito-lt-sys/cpp/torrent/owner.hpp) restores promoted
ranks before submitting the next choice, after cancelling old deadlines.

The [picker check](../../native/ito-lt-sys/cpp/torrent/preferences.hpp) compares
the native file mask, preserves excluded pieces and verifies the ranks
of missing pieces. Ordinary pieces have rank 4, preferred pieces 6 and
pending playback deadlines 7. A shared boundary takes the higher baseline.
The owner retains at most one flag byte per file slot and one preference
bit per piece. The [four Rust cases](../../native/ito-lt-sys/tests/preferences.rs)
and [seven playback tests](../../native/ito-lt-sys/tests/playback.rs) passed.
They include cancellation, malformed flags, padding, a changed selection,
pause and closure with an outstanding deadline.

The [loopback test](../../native/ito-lt-sys/tests/native/torrent/preferences.hpp)
offers all 66 pieces at once from one seed. It first observes rank 7 and
cancels the deadline before starting transfer. It checks rank 6 and the
disabled random startup, whole-piece threshold and automatic sequential
mode. The second file, one 16 KiB piece, receives the first write and is
verified before the first file finishes. Clearing the preference during
transfer restores the previous settings. Exactly 65 pieces arrive and
verify. The excluded third file gets no write. A separate case changes
the real picker behind a successful reply. Inspection fails and the same
owner refuses another send.

At the driver boundary, the first activation left the picker ordinary.
A different transfer at the same control version passed the old route check.
A late activation even crossed the first selection. The [driver cases](../../drivers/ito-libtorrent/src/backend/transfer/selection/tests/preferences.rs)
now require withdrawal before a choice can reuse old slot positions.
They exercise missing and invalid choices, inhibition, a lost reply,
paused recheck and a fresh activation. The [route tests](../../drivers/ito-libtorrent/src/backend/transfer/network/route/tests.rs)
reject a substituted preference or ceiling. [Slot translation](../../drivers/ito-libtorrent/src/backend/transfer/network/preference.rs)
checks reverse order, padding and unselected files at capacity. The driver
library passed 233 tests with local loopback enabled.

## On-demand peer observations

The [ABI check](../../native/ito-lt-sys/src/abi/tests.rs) first accepted 24
instead of returning `Err(Bridge)`. The [session test](../../native/ito-lt-sys/src/torrent/swarm/tests.rs)
then failed with E0599 for `connected_peers`. ABI 25 fixed the page layout
in the [C header](../../native/ito-lt-sys/include/ito_lt.h). A four-byte count
preceded up to 16 rows of 104 bytes. [ABI 27](network-shares.md#desktop-connections-and-recovery) retains that row layout with a larger page.
Each row holds a numeric endpoint, advertised piece fraction in millionths,
payload rates and up to 64 client bytes. The [decoder tests](../../native/ito-lt-sys/src/ffi/torrent/swarm/connected_peers/tests.rs)
cover zero, capacity, overflow and a bad final row. Invalid counters,
endpoints or lengths reject the page. Unsafe display text becomes empty.
Debug output omits peer identity. All 49 bridge library tests passed.

The [native sample](../../native/ito-lt-sys/cpp/torrent/swarm.cpp) excludes
connecting, handshaking and disconnecting peers. A tracked session also
checks the physical route and connection budget before copying the page.
The [partial download](../../native/ito-lt-sys/tests/native/torrent/write_cache.hpp)
sees one handshake advertising two of three pieces (666666 millionths).
Before transfer and after pause the call returns Busy. [Concurrent close](../../native/ito-lt-sys/tests/native/torrent/swarm.hpp)
turns Busy into Stale while the owner is still held and preserves the caller's output.
The native torrent contract passed three consecutive times in 9.97, 8.72
and 9.78 seconds. A later run with route checking passed in 9.81 seconds
and the [C consumer](../../native/ito-lt-sys/tests/native/abi.c) in 0.08 seconds.

The [encrypted loopback contract](../../tests/contracts/libtorrent_peer/swarm/connected_peers.rs)
initially returned Pending after removal. The [driver](../../drivers/ito-libtorrent/src/backend/transfer/gate.rs)
now resolves the binding before reporting control congestion. The test
passed in 2.09 seconds with two distinct partial seeds, a stale task,
pause and a Closed result after drain.

The [managed tests](../../crates/ito-profile/src/status/peers/tests.rs) use
a real registration with no tracker addresses and inject rows for the
delivery races. They reject excess rows, suppress late data after a policy
change, reject a replaced caller and interrupt a waiting query at shutdown.
Together with [writer retention](../../crates/ito-profile/src/playback/sharing.rs),
five tests passed in each of three runs (2.54, 2.44 and 2.44 seconds).

## Transfer limits on the same writer

The [two-session contract](../../tests/contracts/libtorrent/network/trackers/shares/task.rs)
first failed at compile time with E0432 for `ConfigureTask` and E0599 for
its command variant. It compares actual native grants and all SQLite
reservations across an edit, a divisor change and restoration of the
profile share. It [withholds a reply](../../tests/contracts/libtorrent/network/trackers/shares/interruption.rs)
after withdrawal so a repeated turn must inspect without a second send.

The [plain WAN contract](../../tests/contracts/libtorrent_peer/wan/managed/limits.rs)
changes the limits after four verified blocks, retaining the binding,
execution generation and session epoch. Its timing starts at release of
the new peer's first requested block. It ends when the observed payload
counter includes the remaining 196,608 bytes, before the final read.
This includes sampling delay. At 24 KiB/s it allows two 500 ms scheduler
ticks at the edges and requires completion in less than 15 seconds.
The independent sender count and final file comparison check the bytes.

The [collector](../../tools/native/wan_evidence.py) initially rejected the
measurement and omitted the failure location. The [regression tests](../../tools/native/test_wan_evidence.py)
require the sample and marker once each on the plain link. Missing,
repeated, early or truncated measurements and unexpected netem samples
fail. Using Python 3.11 from `tools/native`, `python -B -m unittest
test_wan_evidence test_wan test_workflow` passed 43 tests with simulated
subprocess results. The first integrated check saw control version 2 where the fixture
expected none. For two consecutive ceiling changes require the exact
prior version on each. All six share contracts passed in 1.90 s.

On isolated Linux arm64, a private loopback-only network with Btrfs,
Python 3.11.16 and Rust 1.99.1, the first release run on local changes
over `94319db2` took 8,083,501 microseconds. The repeat on 2027-01-01
(`571e8aa6` code) checked the prefix and owner before connecting the new
peer to avoid accruing credit during those queries. It took 7,092,999
microseconds. Both kept the writer and session. [Four local edits](../../tests/contracts/libtorrent_peer/wan/managed/local_edits.rs)
also kept the original socket. `./tools/check.sh network wan --unshaped --release`
required both link markers and one task sample. Both links also passed
in debug. No other test ran during either release transfer.

## Reproduction and limits

From the repository root use the [native harness](../../tools/native/check.py)
through `./tools/check.sh native`. For focused repeats use its debug target,
set `NATIVE_BUILD` to the CMake directory of that exact bridge build and
use its seed executable for the peer contract.

```sh
host=aarch64-apple-darwin
export CARGO_TARGET_DIR="$PWD/target/native/$host/debug/plain" ITO_LT_SANITIZER=""
export ITO_LT_SEED="$NATIVE_BUILD/probe/probe_seed"
cargo test --offline --locked --target "$host" --features native -p ito-lt-sys --lib --test preferences --test playback
cargo test --offline --locked --target "$host" --no-default-features --features native -p ito-libtorrent --lib
cargo test --offline --locked --target "$host" --features native -p ito-profile --lib -- status::peers playback::sharing::tests
cargo test --offline --locked --target "$host" --features native --manifest-path tests/Cargo.toml \
  --test libtorrent_peer completed_handshakes_are_visible_only_during_the_selected_transfer
cargo test --offline --locked --target "$host" --features native --manifest-path tests/Cargo.toml \
  --test libtorrent -- network::trackers::shares::
cmake --build "$NATIVE_BUILD" --target ito_lt_torrent ito_lt_archive
ctest --test-dir "$NATIVE_BUILD" -R '^managed_torrent_contract$' --repeat until-fail:3 --output-on-failure
ctest --test-dir "$NATIVE_BUILD" -R '^c_consumer$' --output-on-failure
```

These runs cover local ordering with equal availability. Missing pieces,
requests already in flight and playback can change completion order.
For persistence see [managed changes](task-management.md). These runs
cover no mobile devices or public swarm.
