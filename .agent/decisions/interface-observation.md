# Keep local interface facts separate from binding authority

**Decision.** The [system adapter](../../adapters/ito-network-sys/src/lib.rs)
returns numeric assignments, prefixes, active flags and default routes
for one call. Each carries its own interface index. Retain duplicate
ownership and on-link defaults. Only [profile assembly](../map/profile.md)
may depend on the adapter. Recheck addresses in the native listener.

**Why.** A route may change between two system calls. On Windows the
two families can have different indices and a reused index can designate
a different adapter. Check the interface identity. Reject contradictory
observations, missing masks and truncated tables. A down interface or an
unspecified gateway cannot prove an eligible mapping.

**Limits.** Up to 4,096 records per table, 1 MiB per route dump or
Windows table. The cap bounds the application's work and retained data.
The OS allocates the Windows tables and libc creates its address list
before the length can be checked. Release those allocations even on a
failed conversion. Never save interface names or expose numeric addresses
in diagnostics. See the [checks](../evidence/interface-observation.md).

**Rejected.** Guessing the gateway from the subnet, trying public
destinations, making applications supply an index and relying on a
single cached result would all lose evidence on a network change.

**Open again when** the platform stops exposing network observations,
or measurements show that these limits reject a supported deployment.
