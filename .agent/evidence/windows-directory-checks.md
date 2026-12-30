# Windows directory checks and handle growth

2026-12-30 UTC. Ordinary user, Windows 11 25H2 x64 build 26200.9974, local NTFS,
Rust 1.99.1 MSVC. Compare `0280417` with `790f7a6`. Revisions here identify the
adapter sources, verified byte-for-byte after replaying the fixes on `6a80393`. The earlier
[process lock measurement](windows-exit-proof.md#repeated-checks-and-shutdown)
covered one pinned path. Managed files still reopened directories on each audit.

## Same-process measurements

Use a separate process with one profile, a private registered root and one pinned
payload. Warm each operation four times. Sample [GetProcessHandleCount](https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-getprocesshandlecount)
at 0, 100 and 200 operations. Outside the counting window take two handle snapshots
of that same process. Compare [PSS_HANDLE_ENTRY.TypeName](https://learn.microsoft.com/en-us/windows/win32/api/processsnapshot/ns-processsnapshot-pss_handle_entry)
totals and free each walk marker and snapshot. All positive deltas below were
**Process** handles. The number of file handles stayed constant.

| Operation | Before, 0 / 100 / 200 | After, 0 / 100 / 200 |
|---|---|---|
| Counter only | 567 / 567 / 567 | 220 / 220 / 220 |
| `ProcessLock::check` | 567 / 567 / 567 | 220 / 220 / 220 |
| `Root::identity` | 599 / 1,399 / 2,199 | 220 / 220 / 220 |
| Audited payload write | 2,235 / 3,135 / 4,035 | 220 / 220 / 220 |
| Direct Cloud Files query on a pinned directory | 4,041 / 4,141 / 4,241 | 226 / 326 / 426 |

Compare changes within each row. Path depth affects the number of opens.
Invalidate the payload audit before each one-byte `write_payload_at` at offset zero.
This triggers the [same path audit](../../adapters/ito-fs/src/pin.rs) normally
renewed per file after 4 MiB or 250 ms without starting background writeback.

The [direct query](https://learn.microsoft.com/en-us/windows/win32/api/cfapi/nf-cfapi-cfgetsyncrootinfobyhandle)
returned `0x80070001` initially and `0x80070186` after the first fixture exercise.
Both added one process handle per call on this build. Initial admission can still
incur this cost once per path, including the separate lock setup under `LocalAppData`.
Repeated registration or new profile opens can still accumulate handles.
The [call-count regression](../../adapters/ito-winfs-sys/src/open/tests.rs) went from
18 queries to one for admission, creation and eight repeated walks.

## Unmarked descendants of a sync root

On a fresh private test tree only, [register a local sync root](https://learn.microsoft.com/en-us/windows/win32/api/cfapi/nf-cfapi-cfregistersyncroot)
with both hydration and population set to `ALWAYS_FULL`. Use no update flag and
connect no provider. The root, nested directory and chosen final directories had
no reparse bit. The containing-root query succeeded on each of them.

- On both revisions a fresh registration returned `Unauthorized`. Opening the
  existing database through `ProcessLock` and publishing an independent backup
  returned `Configuration`. No new seal, lifetime sidecar or backup appeared.
- At `790f7a6` a previously sealed directory also refused registration and
  `WriteHandle::attach` with `Unauthorized`.
- [Unregistration](https://learn.microsoft.com/en-us/windows/win32/api/cfapi/nf-cfapi-cfunregistersyncroot)
  succeeded. The same registration and open operations succeeded locally. The
  temporary trees were removed. No existing cloud folder was used.

The [creation regression](../../tests/platform/windows/sync.rs) covers a separate case.
At `fb173d4`, both `create_private_directory` and `Root::create_and_register` returned
`Unauthorized` and left empty directories. Both names failed again after unregistration.
The [temporary fixture](../../tools/windows/sync_root.py) checks that the unmarked child
belongs to its newly registered sync root. The two `windows-files local` cases require
both names to remain absent on refusal and succeed on retry after unregistration.

## Eligibility and release

The [Windows regressions](../../adapters/ito-sqlite/src/process_lock/file/tests/reopen/windows.rs)
count checked walks on the calling thread. At `c2e21e4` eight requests after loss of
coverage added eight walks. At `6bcc72c` both startup cancellation and clean shutdown
still added a walk each. At `790f7a6` all three deltas were zero. An eligible execution
still required a fresh walk and independent conflict. A forced directory flush error
after writing the released record still reached the caller.

These short tests do not cover long transfers, a connected sync provider, changes to
sync membership while a root is already registered or other Windows builds.
