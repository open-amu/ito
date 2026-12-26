# Windows contract tests

The 2026-12-25 local checks through `3904a68` used Windows 11 x64, a non-elevated
account, local NTFS, Rust 1.99.1, MSVC 14.44 and Python 3.13 in a uv environment.
The comparison host ran Fedora x86-64 under WSL on ext4.

## Crash evidence

- `31ac2e0`. In the original response loop, invalid UTF-8 disconnected a panicking
  reader. That met the old condition for a successful crash. The [regression](../../tests/faults/restart/peer.rs)
  failed with `assertion failed: !ended(&responses(&b"\xff\n"[..]))`.
  The supervisor now needs a real EOF after the barrier and rejects both damaged
  frames and a normal return. Windows checked the forced exit code and bounded
  lock handoff after host death. Unix retained SIGKILL and one acquisition attempt.
- `807a609`. The [rotation test](../../tests/faults/keychain.rs) used DPAPI in an isolated
  protected directory. Six killed children and a successful replay preserved the
  creation receipt and both encrypted source batches through recovery. The
  interrupted slot could not be reused. Release retired both ciphertexts.
- `b5b2e3e`. Dropping the input pipe after READY on the original
  [segment worker](../../native/ito-lt-sys/probe/client/segment.cpp) produced
  `AssertionError: expected a protocol error after READY, got 1`. The Windows
  worker now returns 2 for that failure. Rejected repair data still returns 1
  before READY. The rebuilt probe passed the [protocol check](../../native/ito-lt-sys/probe/segments/session.py)
  with the EOF, normal close and forced termination cases.

## Managed files

`7668905` and `9d57c97`. The release [runner](../../tools/windows/contracts.py) returned
13 distinct local receipts. These overlap the ordinary contract tests.

| Fixture | Observed result |
|---|---|
| Private NTFS root and members | Inherit-only write access affected an unprotected child. The protected seal, lease and members remained private. Low integrity prevented registration and invalidated a live reader |
| Named streams | Independent byte checks passed. A copied stamp and removal of the original file's stamp both blocked access. The latter kept its file ID and data |
| Locks and sharing | Private directory and persistent identity locks. Whole-file probes conflicted with the reader byte at 2^62 on the lease and member. The probes succeeded after close. A share conflict returned Busy |
| Names and paths | A case-sensitive directory passed its flag to the container and still rejected conflicting targets before reservation. A junction, volume root and temporary subst alias were refused |

The [fixture guard](../../tools/windows/fixtures.py) refused an ordinary directory
for mount and cloud checks, a local drive for the remote check, and a regular
junction for the volume mount predicate. No volume was mounted. The administrator
command failed outside elevated CI. No successful receipts came from those inputs.

## Hosted file receipts

On 2026-12-26 at `f2b5f1e`, the Windows x64 Release jobs for the
[draft PR](https://github.com/open-amu/ito/actions/runs/51883687532/job/160408912615)
and the [manual run](https://github.com/open-amu/ito/actions/runs/51883730307/job/160408986930)
each produced 13 named `local` receipts and all three `admin` receipts.
The [directory symlink](../../tests/platform/windows/admin.rs) prevented registration
without leaving a seal or a child. A file symlink to the original member granted
neither read nor write access and left the data intact. A deterministic
[short-name collision](../../adapters/ito-winfs-sys/src/open/tests/short_name.rs)
blocked exclusive creation and preserved the original file.

The [read-only storage checks](../../tests/platform/windows/volumes.rs) still lack
live receipts for a mounted volume folder, a Cloud Files placeholder directory and
a connected mapped drive. The [cloud state](../../adapters/ito-winfs-sys/src/open/cloud/tests.rs)
and [device flag](../../adapters/ito-winfs-sys/src/open/volume/tests.rs) unit tests
use controlled inputs. They do not exercise a real provider or share.

## Tool checks

`3904a68`. The original style test failed with
`'adapters/db/tests/mod.rs' not found` on Windows because the diagnostics
used Windows separators. [The self-test](../../tools/style/test_style.py) now
checks native paths and both link diagnostics. Its Windows fixture supplies
the two link classifications directly. Unix creates the real links. Both
passed all 10 style tests. This check cannot certify the privileged cases.

## Local checks

The Windows and Fedora results below cover the 2026-12-25 contract changes.
Fedora repeated the full core checks on the documented tree at `304881a`.

| Host | Results |
|---|---|
| Windows core | 1,224 Rust tests including doctests, both ignored-test guards, Clippy, rustdoc, format and tool checks |
| Windows release, managed files | 45 shared root tests, 1 cross-process test and 26 Windows tests. 14 runner tests and 6 dispatcher tests |
| Windows native release and AddressSanitizer | 330 Rust and 19 CTest cases per build. 231 compile commands and 191 native objects audited per workspace |
| Fedora core | 1,179 Rust tests, 621 Python tests and ignored-test guards |
| Fedora native and AddressSanitizer | 351 Rust and 18 CTest cases per build. 230 compile commands and 191 native objects audited per workspace |
| macOS arm64 | Cross-checked the non-native test workspace, including all its enabled targets. No macOS execution or native Keychain run |

The Windows native loopback cases ran serially. All 19 plain CTest cases passed
again after the probe rebuild. The [later hosted checks](windows-ci.md#hosted-results)
and [full host acceptance](windows-host.md#acceptance-boundaries) have separate scopes.
