# Platform status

State: 2026-12-26. "Engine" means managed files, native bridge and driver together.

| Platform | Engine | System TLS for trackers | Key store |
|---|---|---|---|
| macOS arm64 | Tested | Tested | Tested in a process test |
| Linux arm64 | Tested in containers and a virtual machine | Tested | Secret Service, process test |
| Linux x86-64 | Tested in CI | Tested in CI | Secret Service, process test |
| Windows 11 x64 | [Candidate device and local checks](windows-host.md), full host acceptance pending | Direct and [proxy loopback](windows-proxy-tls.md) | DPAPI, tested on one real machine |
| Android arm64 | Not accepted | Refusals tested on one phone, a trusted announce is not | Keystore, tested on one phone except reboot and backup |
| iOS | Not accepted | Simulator only | Simulator only |

Windows 11 x64, 2026-12-25, `97ce34b`: `python -X utf8 -B tools/check.py` with Rust
1.99.1 MSVC passed Clippy, 591 Rust tests including doctests, documentation and the
ignored-test check for domain, ports, engine, runtime and SQLite. This local result
excludes managed files, Windows-specific SQLite file guarantees and the driver.

Windows 11 x64, 2026-12-25, `bc092e4`: the same MSVC checks passed with `ito-winfs-sys`
included (601 Rust tests). The separate release checks for tracker TLS and DPAPI passed.
The [volume check](../../tools/windows/volume.py) returned one `ITO_DIRECTORY_FLUSH_OK NTFS`
receipt on each of two local NTFS volumes.
The [test](../../adapters/ito-winfs-sys/src/directory/tests.rs) checked process elevation
and the file system on the directory handle. With add-file, add-subdirectory and synchronize
access, both flushes succeeded, one after creating and syncing a file and one after creating
a subdirectory. Requesting ReFS on NTFS failed without a receipt. No ReFS volume was available.
These results cover syscall success only. Power loss and recovery remain untested.

## Managed file backend split

On 2026-12-25 the Linux x86-64 ext4 tests under Fedora WSL compared `13464a4` and
`89ab076` in both directions. One [probe](../../tests/src/bin/remount_probe.rs) process
sealed a root, saved a manifest and wrote the first bytes. A process built from the other
revision reopened the group, appended, read back and drained it. Both pairs preserved
the original seal. This checked format compatibility on the same mount. The
[record test](../../adapters/ito-fs/tests/v1_unix_records.rs) independently checked
the root, lease and stamp bytes.

On the same host and date, `0ea46cf` repeated both directions and passed
`./tools/check.sh` (1,173 Rust and 565 Python tests), the ignored-test check and
`./tools/check.sh native` (350 Rust and 18 CTest cases). All 20 `ito-fs` release
tests passed. The quota test injected the Unix error code without filling a disk.

On 2026-12-26 the maintainer reported [16 alternating pairs on macOS arm64](https://github.com/open-amu/ito/pull/54#issuecomment-8081372989).
The M5 Pro on AC compared release builds at `35efc8d` and `4f91b74`. All four 95% intervals
for buffered 16 KiB reads and appends stayed below 1.10. This covers the full stack
on that Mac. It does not isolate the split or measure cold reads, downloads or playback.

## Windows managed files

On 2026-12-25, `4630015` passed the following local checks with Rust 1.99.1.

| Host or target | Scope and result |
|---|---|
| Windows 11 x64 MSVC | `python -X utf8 -B tools/check.py` passed 1,179 Rust tests across the default members and non-native contracts, Clippy, rustdoc and both ignored-test checks |
| Fedora x86-64 under WSL, ext4 | `./tools/check.sh` passed 1,178 Rust tests and 565 Python tests. No ignored Rust tests. All 23 file adapter release tests passed |
| Same Linux host | `./tools/check.sh native` passed 350 Rust and 18 CTest cases, plus the native build audit |
| macOS arm64 cross-target | The release library, Clippy for all file adapter targets and rustdoc passed. No macOS execution or performance data |

The Linux remount probe repeated the same-mount comparison with `13464a4`
in both directions. Reopen, append, readback and drain succeeded with the
original seal intact. [Historical receipts](../../tests/contracts/files/legacy.rs)
also replayed under the stricter admission rules on both Windows and Linux.

On 2026-12-25 the NTFS implementation at `15efc8b` passed the Windows 11 x64
MSVC release tests for the file adapter and its two system crates (57 tests
including doctests). The ordinary-user directory probe returned separate NTFS
receipts on two volumes. Running the release [root contracts](../../tests/platform/roots.rs),
[process handoff](../../tests/platform/survivor.rs) and [Windows tests](../../tests/platform/windows.rs)
on the second volume passed 55 cases. No power-loss test was performed.

The [record checks](../../tests/platform/windows/records.rs) read the owner seal,
lease and streams independently. They rejected copied or absent stamps and
confirmed that a reader keeps the ancestor lock after the host closes.
The tests also covered byte-range contention, a 259-unit path, protected
creation, junctions, hard links and reopening a relocated root for drain.

The local non-cloud directory probe returned `ERROR_INVALID_FUNCTION`.
The [cloud check](../../adapters/ito-winfs-sys/src/open/cloud.rs) required
a working platform, no reparse point and clear placeholder state in this case.
The [Windows contract checks](windows-contracts.md) distinguish observed ACL,
integrity and drive alias results from simulated device and cloud states.
They also list the privileged and external fixtures that still need evidence.
ReFS is [unsupported](../decisions/windows-scope.md#merge-and-acceptance).

## Windows SQLite

2026-12-25, `d57e7d5`, Rust 1.99.1. Windows 11 x64 MSVC ran as an ordinary
user with Defender real-time protection enabled. The default and release test
directories were on two different local NTFS volumes.

| Host | Checks |
|---|---|
| Windows | `python -X utf8 -B tools/check.py` passed 1,207 Rust tests across the default members and non-native contracts, Clippy, rustdoc and the ignored-test checks |
| Windows, second volume | `cargo test --release --locked -p ito-sqlite` passed all 268 tests |
| Fedora x86-64 under WSL, ext4 | `./tools/check.sh` passed 1,178 Rust tests and 565 Python tests |
| Same Linux host | `./tools/check.sh native` passed 350 Rust and 18 CTest cases and the native build audit |

The [platform contracts](../../tests/platform/windows/sqlite.rs) rejected file-only write inheritance, junctions and extra links.
The adapter exercised WAL reads and writes, checkpoints and [forced process exit](../../adapters/ito-sqlite/src/open/tests/interruption.rs)
during upgrade and restore. [Publication tests](../../adapters/ito-sqlite/src/open/backup/windows/tests.rs)
preserved a competing file and retained a readable backup when the final flush failed.
These checks cover process recovery. Power-loss survival and ReFS support remain unproven.

On 2026-12-26, `164883a` [upgraded a Windows v12 profile](../../adapters/ito-sqlite/src/open/tests/upgrades/windows.rs)
at 231 UTF-16 units, preserved its first backup and restored a shorter copy of the retry.

## Windows native bridge

On 2026-12-25, `e3a3f28`, the Windows 11 x64 build used Rust 1.99.1, MSVC 14.44,
SDK 10.0.26100.0, Python 3.13, CMake 3.31 and Ninja 1.13. The pinned
inputs are listed in [sources.lock](../../native/ito-lt-sys/sources.lock).
The [peer contracts](../../tests/contracts/libtorrent_peer.rs) use local
loopback. Only Linux includes its network namespace cases.

| Local checks | Passed |
|---|---|
| Windows core and tools | 1,207 Rust tests, 108 native tool and 12 probe tests, native Clippy |
| Windows `native --release` and `--release --sanitizer address` | Each ran 320 Rust and 19 CTest cases serially, checked 231 compile commands and traced 191 native objects for both workspaces |
| Fedora x86-64 under WSL, ext4 | 1,178 Rust and 597 Python core tests. Native and ASan each ran 350 Rust and 18 CTest cases, checked 230 commands and traced 191 native objects |
| macOS arm64 cross-check | Rust bridge and driver with native disabled. No macOS host test |

An independent incremental build using the [Windows options](../../native/ito-lt-sys/cmake/BridgeOptions.cmake)
with Chinese compiler output tracked a header-only edit, rebuilt the object
and changed the executable's result. The bridge build tracked `ito_lt.h`.

Parallel peer cases could stall. During a separate serial run, the seed
reported error 10013 binding UDP to TCP-selected ports 50984 through 51009.
Those ports fell inside a UDP exclusion. A controlled UDP conflict also
produced 10048. Only the test loopback now preflights pairs. Separately,
a Rust child inherited Boost.Asio TCP and UDP sockets in this build.
See [Windows network](windows-network.md) for the fix, regression evidence,
adapter authorization and the scope of the port and multicast tests.

## Open before a feature may be enabled

- **First listen prompt**, macOS and Linux firewalls: not observed with a signed release package.
- **Proxy together with an HTTPS tracker**, macOS, iOS, Android and Windows: rule out certificate retrieval
  outside the proxy before enabling both together. Windows still needs controlled gateway evidence.
- **Local peer discovery**, iOS and Android: needs permissions and a device test.
- **Android**: a device with 16 KiB pages and the final app package.
- **Exit survey of the embedding app**, all platforms: recovery after both processes died needs one, see
  [exit-needs-independent-proof](../decisions/exit-needs-independent-proof.md).
- **iOS key store**: behaviour while locked and after a forced restart needs a device.
- **Windows engine**: dual-adapter multicast, cross-user release checks, firewall interaction, proxy certificates and full platform acceptance remain open. See
  [windows-scope](../decisions/windows-scope.md).

Commands: `./tools/check.sh platform TARGET [--exercise]`. For Android, `--exercise` creates an emulator and
runs only on a hosted CI runner. Code:
[platforms.py](../../tools/network/platforms.py).
