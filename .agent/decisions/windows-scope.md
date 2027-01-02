# Scope of Windows support

**Decision** (2026-12-23, revised 2026-12-27). The Windows port targets the full engine contract.

- Windows 11 versions that Microsoft still services, x64 first, ARM64 accepted separately.
- Local NTFS only. ReFS is currently unsupported. See [volume levels](volume-levels.md) for other storage.
- Dynamic C runtime (`/MD`), as Rust uses by default.
- Managed file paths allow at most 259 UTF-16 units. [SQLite profiles](../../docs/platforms/windows.md#sqlite)
  reserve space for upgrade backups and locks. Longer paths return `OutOfRange`.
- Any reparse point on the path is refused, including junctions, mounted folders and cloud folders.
- Ito runs as a normal user and never changes permissions of existing user folders.
- Windows file system calls live in [ito-winfs-sys](../../adapters/ito-winfs-sys/src/lib.rs).
  A managed file backend needs directory flush evidence from an ordinary user on each supported
  file system. An elevated CI result cannot establish that a desktop process has the required access.
  [ito-fs](../../adapters/ito-fs/src/os.rs) selects the backend with `cfg`. Shared code owns the
  record contents and audit schedule. Unix supplies its original eight-byte inode encoding so
  existing seals, leases and stamps survive the move to 128-bit in-memory object numbers.
- [Cache-only Windows trust](platform-tls-and-proxy.md#windows-proxy-verification) does not clear the host restriction below.

**Why.** The same contract tests must pass on every platform. A platform trait would only pretend that both can
exist in one process.

**Rejected.** Windows 10, a quick version without file identity checks, and a runtime trait for the platform.

**Today.** See [platform evidence](../evidence/platforms.md) for the tested subset.

## Merge and acceptance

On 2026-12-26 the [maintainer](https://github.com/open-amu/ito/pull/62#issuecomment-8081616091)
allowed the Windows stack to merge with five documented deferrals. On 2026-12-27
the [maintainer](https://github.com/open-amu/ito/pull/75#pullrequestreview-6521030390) accepted
the results on [one development machine](../evidence/windows-host.md). PR #75 completes
the engine port for Windows 11 x64 on local NTFS. No clean installation, VM or second
PC is required for this decision. [Application and hardware checks](../../docs/plans/mobile-and-desktop-checks.md)
remain open on the same basis as on macOS.

- ReFS registration returns `Unavailable`.
- Recovery covers forced process termination. Real power loss belongs to the
  [release plan](../../docs/plans/release.md#步骤).
- Keep forced proxy and HTTPS trackers disabled in combination. System certificate
  checks could reveal the user's address. Require evidence from a controlled
  gateway covering all outbound traffic before lifting this restriction.
- Port exclusivity was tested under the [same account](../evidence/windows-host.md#same-user-port-checks).
  Isolation across physical network adapters is unverified.
- [Many small files](../evidence/windows-multifile-checkpoints.md) can stall playback
  and progress queries during a checkpoint. Slower volumes were not measured.

## Implementation decisions

**Managed files** (2026-12-25). The [volume gate](../../adapters/ito-volume-sys/src/windows.rs)
runs before root creation. A directory flush reopens the pinned directory using an
empty NT name and verifies the full identity. ReOpenFile denied access on the test host.
Only the NTFS backend emits Windows v1 records. Rollback requires closing the leases and
retaining those roots for a compatible build. Never convert their seals to Unix v1.

A [Cloud Files query](../../adapters/ito-winfs-sys/src/open/cloud.rs) detects an enclosing sync
root even without reparse attributes. Check the pinned parent before creating a directory
so refusal leaves the name free. For an existing directory, check its own handle at
registration or initial open. Lock setup checks `LocalAppData` before creating either
private component. Query once per path. Repeating the query during audits
[accumulated process handles](../evidence/windows-directory-checks.md). Keep reparse
checks on every component and identity and permission checks on routine reopens.

The maintainer chose a common collision rule for new targets. Changing stored keys or
rejecting existing receipts would break replay. Keep the old key construction and check
the full original request before returning a matched receipt.

**Test evidence** (2026-12-25). Windows gives [forced exits](https://github.com/rust-lang/rust/blob/58cf8f9c35b355199727627d07ae34a4e2846d67/library/std/src/sys/process/windows.rs#L712)
the same status as some application failures. Require the barrier, exit status and an
intact response pipe ending without a normal frame. Only a proven kill permits the
[bounded wait](../../tests/src/crash.rs) for asynchronous [lock release](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-lockfileex).
Keep immediate contention visible elsewhere. Let the [platform runner](../../tools/windows/contracts.py)
distinguish ordinary-user checks, privileged CI fixtures and external storage.
An ordinary directory can detect a broken fixture check, but cannot prove how a
provider, remote device or mounted volume behaves.

**Reference machine** (revised 2026-12-27). The [development machine](../evidence/windows-host.md)
remains a diagnostic device. Formal reference selection and baseline measurements
belong to the [release plan](../../docs/plans/release.md#步骤). Compare diagnostic ratios
within each machine. Running the macOS smoke path would still require an APFS reference volume
and feed the [series accounting](../../bench/baseline/series.py). Use separate local
diagnostics with fresh files, identical block contents and alternating order.
The [Windows process counters](https://learn.microsoft.com/en-us/windows/win32/api/winnt/ns-winnt-io_counters)
include non-file transfers. They cannot establish physical write amplification.

**Native CI** (revised 2027-01-02). Split Release by [measured time](../evidence/parallel-ci.md).
Keep the file checks with workspace tests and run contracts on a separate machine.
Each job builds and audits its own binaries with a separate object cache. A single
[matrix result](https://docs.github.com/en/actions/reference/workflows-and-actions/contexts#needs-context)
cannot identify a missing suite. The [gate](../../tools/native/gate.py) requires both
results and each file step. On manual runs and pushes to main it requires two independent ASan results
for the same Windows scope. A single instrumented run exhausted 90 minutes before the peer contracts.

Keep LF from checkout through submodule verification. Pinned changes match bytes.
[CMake](https://cmake.org/cmake/help/latest/envvar/CMAKE_LANG_COMPILER_LAUNCHER.html)
reads the compiler launcher on the first configuration. Reuse objects only,
keep the executable and configuration outside the restored directory and require
cache activity even on a cold build. The Ninja dependency audit still applies to
[MSVC cache hits](https://github.com/ccache/ccache/blob/v4.14.4/src/ccache/compiler/msvc.cpp).

**SQLite** (2026-12-25). The Windows VFS ignores `SQLITE_OPEN_NOFOLLOW` and creates
its own journals. Resolving a path first would hide junctions. Pin each component
and [check the private parent](../../adapters/ito-sqlite/src/open/file/windows/directory.rs),
including grants inherited only by files. Use the stored long name to keep short
aliases from selecting a second profile lock. Keep whole-file locking and the
process owner check on both platforms.

An ordinary no-clobber rename lacks write-through on Windows. The [backup publisher](../../adapters/ito-sqlite/src/open/backup/windows.rs)
uses a protected staging file in the same directory. Only the staging name can be
cleaned up on failure. After a successful rename a failed flush leaves the copy
for inspection. Close all connections before rollback. The schema and backup
marker are unchanged. Earlier Windows builds cannot enforce these checks.

**Native build** (2026-12-25). Use x64 MSVC with Ninja because the audit needs
every compile command. Keep debug information in the objects and check that Ninja
learned the ABI header dependency even with localized compiler output. MSVC emits
no public function table in a linked executable. Match its linker map to the image
and to the archives built by the current Cargo invocation. Only the address build
includes the dynamic ASan runtime and the library for assertion backtraces.
Reverting the branch and rebuilding in a fresh target directory needs no ABI or
on-disk migration. Interface authorization and proxy policy remain separate checks.

Keep Windows loopback contracts serial across cases. Each case retains its own
parallel readers, transfers and process barriers. Parallel cases interfered with
one another and could stall on teardown. The cause of those stalls is unproven.

Windows can reserve different ranges for TCP and UDP. A kernel-selected TCP
port may be unavailable to libtorrent's UDP companion. For a test-only loopback
grant, [check a pair](../../native/ito-lt-sys/cpp/torrent/loopback/port.hpp)
before starting the session. Close both temporary sockets and disable fallback.
The port is available to other processes between the check and the final
bind. A competing bind fails the session. Public listeners keep their own policy.

**Listener ownership** (2026-12-25). Windows adapter GUIDs cannot serve as
interface names for the Unix lookup. Require one unambiguous assignment on an
active adapter. Conflicting family indices cannot be represented by ABI 20.
Reject the grant instead of picking one family. Bound enumeration to three
attempts with a 4 MiB request ceiling so a changing table cannot exhaust a worker.

Keep BEP 14 port 6771 shared. Only a suggestion can be lost to a competing
listener. Join by the granted [interface index](https://learn.microsoft.com/en-us/windows/win32/api/ws2ipdef/ns-ws2ipdef-ip_mreq)
because a unicast address may move during setup. Check the destination and
receiving index on each packet. TCP, uTP and DHT have exclusive owners. See the [network path](../map/network.md#windows-listeners).

Any process launch with handle inheritance can outlive a session. Clearing
inheritance after socket creation leaves a race with that launch. Set
`WSA_FLAG_NO_HANDLE_INHERIT` at creation for all Windows Asio consumers and
the local discovery receiver. Keep the pinned inputs intact. Rollback requires
retiring listeners, closing the host and rebuilding the native consumers
together. Older builds lack these Windows checks. No persistent data changes.
