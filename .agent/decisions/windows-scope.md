# Scope of Windows support

**Decision** (2026-12-23, revised 2026-12-26). The Windows port targets the full engine contract.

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
- For proxied HTTPS use [cache-only Windows trust](platform-tls-and-proxy.md#windows-proxy-verification).

**Why.** The same contract tests must pass on every platform. A platform trait would only pretend that both can
exist in one process.

**Rejected.** Windows 10, a quick version without file identity checks, and a runtime trait for the platform.

**Today.** See [platform evidence](../evidence/platforms.md) for the tested subset.

## Merge and acceptance

On 2026-12-26 the [maintainer](https://github.com/open-amu/ito/pull/62#issuecomment-8081616091)
allowed the port to merge with five explicit deferrals. Local checks cover only the
tested file system, process exits, interfaces, network paths and account.

- Keep ReFS outside the supported set. Registration returns `Unavailable`.
- Claim recovery only after forced process termination. Real power loss belongs to
  the existing [release plan](../../docs/plans/release.md#步骤).
- Document that isolation across physical adapters remains untested.
- Keep forced proxy and HTTPS trackers disabled in combination until a controlled
  gateway accounts for all outbound traffic from the machine.
- Limit port exclusivity claims to the [same account](../evidence/windows-host.md#same-user-port-checks).
  A second local account suffices for the deferred check.

Require a conclusion or a documented deferral with limits for each item. Keep Windows
outside formal acceptance, the reference set and baseline measurements until all five
are resolved and the [host checks](../../docs/plans/windows-port/tests-and-acceptance.md#完整宿主验收) pass.
Use draft PRs during development and trigger the full workflow once before merging
the stack to cover macOS. Compare Windows and Mac diagnostics using ratios measured
on each machine. Port the benchmark tools in a separate PR after merge.

## Implementation decisions

**Managed files** (2026-12-25). The [volume gate](../../adapters/ito-volume-sys/src/windows.rs)
runs before root creation. A directory flush reopens the pinned directory using an
empty NT name and verifies the full identity. ReOpenFile denied access on the test host.
Only the NTFS backend emits Windows v1 records. Rollback requires closing the leases and
retaining those roots for a compatible build. Never convert their seals to Unix v1.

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

**Reference machine** (2026-12-25). Keep the [Windows candidate](../evidence/windows-host.md)
outside the judged series until every [host check](../../docs/plans/windows-port/tests-and-acceptance.md#完整宿主验收)
has passed. Running the macOS smoke path would still require an APFS reference volume
and feed the [series accounting](../../bench/baseline/series.py). Use separate local
diagnostics with fresh files, identical block contents and alternating order.
The [Windows process counters](https://learn.microsoft.com/en-us/windows/win32/api/winnt/ns-winnt-io_counters)
include non-file transfers. They cannot establish physical write amplification.

**Native CI** (2026-12-25). Use separate release and address jobs. A single
[matrix result](https://docs.github.com/en/actions/reference/workflows-and-actions/contexts#needs-context)
cannot tell the gate which mode ran. Require each file step separately on release.
The [gate](../../tools/native/gate.py) derives the address requirement from the event
and ref, independently of the job guard. The two jobs share no compiler cache key.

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
