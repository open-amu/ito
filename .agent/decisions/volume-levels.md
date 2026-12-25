# Volume levels

**Decision** (2026-12-23, not implemented yet). A storage location gets one of four levels by probing what the volume
can do, never by its name.

| Level | Typical | Guarantee |
|---|---|---|
| Full | APFS, HFS+ with owners, ext4, XFS, Btrfs, NTFS, ReFS | Everything in the file ownership design |
| Restricted | exFAT, FAT32, external disks that ignore owners | No privacy from other local users, always a full recheck |
| Network | SMB, NFS | Restricted, plus the limits of remote locks and caches |
| Unsupported | Read-only, sync folders, volumes without working locks | Registration refused |

Opening relative to a pinned directory, exclusive creation and working locks are required at every level.

**Why.** Users expect the same volumes as in other download programs. Refusing them all is not acceptable, and
pretending that they give full guarantees is worse. The host shows what is missing before the user confirms.

**Rejected.** A list of file system names, and folders managed by a sync engine such as cloud drives. Those may move or
evict a file in the middle of a download.

**Today.** The full level exists on Linux and macOS and for local NTFS on Windows.
ReFS still needs independent directory flush and stream evidence.

Code: [ito-fs](../../adapters/ito-fs/src/lib.rs), [ito-volume-sys](../../adapters/ito-volume-sys/src/lib.rs).
