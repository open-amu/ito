# Windows network checks

2026-12-25, Windows 11 x64, `12b9ed7`. Toolchain and pinned native inputs as in
[Windows native bridge](platforms.md#windows-native-bridge). Linux runs used the
same Git tree on Fedora x86-64 under WSL, ext4. All network fixtures ran on
loopback. The isolated fixtures used no external tracker, peer or bootstrap node.

## Local results

| Check | Result |
|---|---|
| Windows core and tool tests | 1,207 Rust tests and 115 native Python tests passed, plus formatting, native Clippy and rustdoc |
| MSVC release and AddressSanitizer | Each passed 328 Rust and 19 CTest cases, checked 231 compile commands and traced 191 native objects in both Rust workspaces |
| Fedora core and native | 1,178 Rust and 604 Python core tests. Native and ASan each passed 351 Rust and 18 CTest cases with 230 compile commands and 191 objects |
| Isolated Linux WAN | 22 plain and 1 netem contract, 7 HTTPS cases, LAN, IPv4 and IPv6 DHT, PEX and gateway cleanup |
| macOS arm64 | Bridge and driver checked without native support. No macOS execution |

The [WAN runner](../../tools/native/wan.py) used an ext4 temporary directory
mounted privately for the run. `sudo` cleared `TMPDIR` on this host and the
default tmpfs cannot host a managed root. The host mount was unchanged.
Calibration measured a 20.03 ms median round trip, 0.079% packet loss and
9.45 Mbit/s. These are link checks only.

## What the tests establish

- [Synthetic Windows adapter tables](../../native/ito-lt-sys/tests/native/transport/adapters.hpp)
  exercised IPv4, IPv6 and dual assignment, zero or unequal family indices,
  disabled interfaces, tentative addresses, short records and addresses split
  between adapters. A separate local probe accepted the actual loopback index and refused a different index.
- [Packet metadata](../../native/ito-lt-sys/src/multicast_windows/packet/tests.rs)
  rejected another link, unicast, missing or malformed control data and both
  truncation flags. [Assignment tests](../../native/ito-lt-sys/src/multicast_windows/interface/tests.rs)
  modeled address migration, disappearance and ambiguous ownership. The
  [live option test](../../native/ito-lt-sys/src/multicast_windows/tests.rs)
  rejected a mismatched grant and loss of packet information.
- Two [loopback receivers](../../drivers/ito-libtorrent/src/backend/local/sockets/windows.rs)
  shared port 6771. Both discarded an oversized datagram and received the
  next complete one with its source intact. [Poll tests](../../drivers/ito-libtorrent/src/backend/local/tests.rs)
  charged every discard against 32 reads.
- The [transport contract](../../native/ito-lt-sys/tests/native/transport/exclusive.hpp)
  read back reuse on the contender. IPv4 and IPv6 TCP, uTP and DHT endpoints
  refused a competing bind while active and accepted the same bind after close.
  The read-only DHT used an empty bootstrap list. The [UDP check](../../native/ito-lt-sys/tests/native/ipv6_protection.cpp)
  read back exclusive use for both families.
- With pinned unmodified Boost, [the child test](../../native/ito-lt-sys/tests/native/transport/inheritance.hpp)
  found inheritable TCP listener, client, synchronous and asynchronous accept
  handles and UDP. Both rebinds failed and EOF was missing. With the checked
  header the child inherited the control event alone among those handles.
  Both rebinds and EOF succeeded before releasing the child. A Rust
  `Command` probe repeated the before and after results using pipes for synchronization.
- The [build audit](../../tools/native/test_asio_source.py) rejected altered
  generation sites, extra files, aliases, header substitution and stale
  dependencies. A real cached probe still pointing at the original header
  failed the dependency check until rebuilt.

## Limits

These tests do not establish external reachability, delivery on a real second
adapter, port ownership across user accounts or the behaviour of the signed
package. They do not identify the cause of earlier parallel test stalls.
Keep the [host checks](../../docs/plans/windows-port/tests-and-acceptance.md)
and [proxy certificate results](windows-proxy-tls.md) separate.
