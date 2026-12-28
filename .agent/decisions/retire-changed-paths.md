# Retire a writer after a path change

**Decision.** A changed task folder, replaced member or extra link denies ordinary
closure and sealing. It need not block removal or an explicit unsealed retirement.
[Sync the original pins](../../adapters/ito-fs/src/write_handle/managed.rs) and join
writeback before classifying any path failure. A native pause checks the root and
lease and invalidates every transfer audit. A denied final path audit requires a
fresh check of the original root and group lock before reporting `ChangedPaths`.
No sync, join, lease or other I/O error qualifies.

**Why.** The children of a task directory cannot attest whether the writer is still
alive. The [driver](../../drivers/ito-libtorrent/src/backend/transfer/retirement.rs)
must stop the original session and its children and close every handle. The host
checks the binding and takes the independent exclusive lease before committing.
A new link cannot keep a stopped writer alive on hosts without process exit proof.

**Rejected.** Treating a changed file as absent loses the distinction needed by
the file audit. Accepting a generic failure in the driver can hide a failed sync
or lost lock. Reusing a successful capture after a late path change could certify
a group that never passed the final audit. Keep ordinary shutdown strict, retain
the claim on handoff and require fresh admission and a full recheck.

**Open again when** retirement can change files, the group lock moves into
the user-visible tree, or a driver can retain a handle after confirming stop.
