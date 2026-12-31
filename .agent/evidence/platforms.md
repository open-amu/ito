# Platform status

"Engine" covers managed files, native bridge and driver together.

| Platform | Engine | System TLS for trackers | Key store |
|---|---|---|---|
| macOS arm64 | Tested | Tested | Tested in a process test |
| Linux arm64 | Tested in containers and a virtual machine | Tested | Secret Service, process test |
| Linux x86-64 | Tested in CI | Tested in CI | Secret Service, process test |
| Windows 11 x64 | Tested on [one development machine](windows-host.md#environment), local NTFS only | Direct and [proxy loopback](windows-proxy-tls.md) | DPAPI, tested on one real machine |
| Android arm64 | Not accepted | Refusals tested on one phone, a trusted announce is not | Keystore, tested on one phone except reboot and backup |
| iOS | Not accepted | Simulator only | Simulator only |

The Windows [download and seeding](windows-engine-writeback.md#throughput) results are diagnostic.
At `fa04cc1`, [256 files](windows-multifile-checkpoints.md) stalled playback for 0.7–0.8 s
at both running checkpoints. The longest progress query took 0.79 s. Slower volumes remain unmeasured.

On 2026-12-25, [Windows core](windows-ci.md) passed 591 Rust tests at `97ce34b` with Rust 1.99.1 MSVC
and 601 with `ito-winfs-sys` at `bc092e4`. Tracker TLS and DPAPI passed separately.
At `bc092e4`, both local NTFS volumes returned [`ITO_DIRECTORY_FLUSH_OK NTFS`](../../tools/windows/volume.py).
The [test](../../adapters/ito-winfs-sys/src/directory/tests.rs) verified a non-elevated process and the file system by handle. With add-file, add-subdirectory and synchronize
access, flushes succeeded after creating and syncing a file and after creating a subdirectory.
Requesting ReFS on NTFS failed without a receipt. No ReFS volume or power-loss test was available.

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
The [hosted file receipts](windows-contracts.md#hosted-file-receipts) cover
symbolic links and short names. The three external fixtures still lack live results.
ReFS returns [`Unavailable`](../decisions/windows-scope.md#merge-and-acceptance).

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
These checks cover process recovery. Power-loss survival remains unproven.

On 2026-12-26 Windows 11 x64 admitted a 232-unit path. Upgrading a v12 profile at
250 UTF-16 units acquired the lock, then failed with `OutOfRange` and no backup.
At `164883a` only the [resolved profile](../../adapters/ito-sqlite/src/open/file/windows.rs)
reserved space for the backup suffix and lock. Creation at 232 failed before locking.
The [231-unit upgrade](../../adapters/ito-sqlite/src/open/tests/upgrades/windows.rs)
preserved the first backup and v12 data in the retry. Restore required a shorter copy.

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

On 2026-12-26 Fedora with libc++ 23.1.8 headers reproduced the macOS arm64 build
failure at `4f91b74`. `-Werror` rejected the deprecated `no_message_available`.
At `338cc3d` the [disk probe](../../native/ito-lt-sys/probe/disk/recovery.cpp) checked
`ENODATA` in the generic category and compiled with the same flags. Fedora passed 351 Rust and
18 CTest cases. [Hosted macOS Debug and Release](windows-ci.md#hosted-results)
passed at `f2b5f1e`. The Windows error source did not change.

The [localized MSVC build](windows-ci.md#toolchain-and-cache) tracked header edits
and the bridge build tracked `ito_lt.h`. At `e3a3f28`, parallel peers could stall.
In a serial run, TCP-selected ports 50984 through 51009 fell in a UDP exclusion
and UDP binds failed with 10013. A controlled conflict returned 10048. See
[Windows network](windows-network.md) for inherited sockets and multicast test limits.

## Open before a feature may be enabled

- **First listen prompt** on macOS, Linux and Windows remains untested with the packaged application.
- Hosts on macOS, iOS, Android and Windows must block **forced proxy with HTTPS trackers**.
  Certificate checks could bypass the proxy and expose the user's IP address.
- **Local peer discovery**, iOS and Android: needs permissions and a device test.
- **Android**: a device with 16 KiB pages and the final app package.
- **Exit survey of the embedding app** remains disabled on mobile. [Windows x64](windows-exit-proof.md) covers local NTFS. [Linux x64](linux-exit-proof.md#linux-x64-ci)
  passed remount and container checks at `ec210b00`. Physical disk removal remains unverified on Linux.
- **iOS key store**: behaviour while locked and after a forced restart needs a device.
- Windows still needs [checks](../../docs/plans/mobile-and-desktop-checks.md) for package launch, protected
  folders, gateway traffic, cross-user ports, dual-adapter multicast and external storage fixtures.

Android [hosted CI](../../tools/network/platforms.py) creates a fresh emulator. On 2026-12-31,
`d4ae7eaa` reported an unknown launch and no receipt. Both [roles](../../tools/network/store_android.py)
passed as instrumentation in a fresh API 36 arm64 TV emulator. No phone or reboot coverage.
