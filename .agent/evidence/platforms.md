# Platform status

State: 2026-12-25. "Engine" means managed files, native bridge and driver together.

| Platform | Engine | System TLS for trackers | Key store |
|---|---|---|---|
| macOS arm64 | Tested | Tested | Tested in a process test |
| Linux arm64 | Tested in containers and a virtual machine | Tested | Secret Service, process test |
| Linux x86-64 | Tested in CI | Tested in CI | Secret Service, process test |
| Windows 11 x64 | Not built yet | Tested on one real machine | DPAPI, tested on one real machine |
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

For `aarch64-apple-darwin`, Rust 1.99.1 cross-built the release library and docs
and checked all `ito-fs` targets with Clippy. The Linux tests exercised the Darwin
batching rules using callbacks. Real macOS file operations and the interleaved
performance comparison with `13464a4` remain open.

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
Remote device flags, low integrity labels and cloud states were tested using
controlled inputs. A real sync provider, mounted folder, mapped share, subst
drive, privileged symbolic links and forced short names remain unverified.
ReFS remains disabled pending ordinary-user directory flush and stream tests.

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

The [platform contracts](../../tests/platform/windows/sqlite.rs) rejected untrusted
access, including file-only inheritance, junctions and additional hard links.
The adapter exercised WAL reads and writes, checkpoints and [forced process exit](../../adapters/ito-sqlite/src/open/tests/interruption.rs)
during upgrade and restore. [Publication tests](../../adapters/ito-sqlite/src/open/backup/windows/tests.rs)
preserved a competing file and retained a readable backup when the final flush
failed. These checks establish process recovery and successful system calls.
They do not establish power-loss survival, ReFS support or macOS performance.

## Open before a feature may be enabled

- **First listen prompt**, macOS and Linux firewalls: not observed with a signed release package.
- **Proxy together with an HTTPS tracker**, macOS, iOS and Android: the system certificate check may fetch
  revocation data or intermediates outside the proxy. Do not enable both together until this is ruled out.
- **Local peer discovery**, iOS and Android: needs permissions and a device test.
- **Android**: a device with 16 KiB pages and the final app package.
- **Exit survey of the embedding app**, all platforms: recovery after both processes died needs one, see
  [exit-needs-independent-proof](../decisions/exit-needs-independent-proof.md).
- **iOS key store**: behaviour while locked and after a forced restart needs a device.
- **Windows engine**: the native bridge, driver and full platform acceptance remain open. See
  [windows-scope](../decisions/windows-scope.md).

Commands: `./tools/check.sh platform TARGET [--exercise]`. For Android, `--exercise` creates an emulator and
runs only on a hosted CI runner. Code:
[platforms.py](../../tools/network/platforms.py).
