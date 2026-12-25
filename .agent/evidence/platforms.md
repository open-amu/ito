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

## Open before a feature may be enabled

- **First listen prompt**, macOS and Linux firewalls: not observed with a signed release package.
- **Proxy together with an HTTPS tracker**, macOS, iOS and Android: the system certificate check may fetch
  revocation data or intermediates outside the proxy. Do not enable both together until this is ruled out.
- **Local peer discovery**, iOS and Android: needs permissions and a device test.
- **Android**: a device with 16 KiB pages and the final app package.
- **Exit survey of the embedding app**, all platforms: recovery after both processes died needs one, see
  [exit-needs-independent-proof](../decisions/exit-needs-independent-proof.md).
- **iOS key store**: behaviour while locked and after a forced restart needs a device.
- **Windows engine**: the ordinary-user ReFS directory flush is still open. See
  [windows-scope](../decisions/windows-scope.md).

Commands: `./tools/check.sh platform TARGET [--exercise]`. For Android, `--exercise` creates an emulator and
runs only on a hosted CI runner. Code:
[platforms.py](../../tools/network/platforms.py).
