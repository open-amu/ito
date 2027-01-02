# Editing trackers and reading their status

Terms in the [network glossary](../rules/terms/network.md)

| Names | Scope of the checks |
|---|---|
| `TrackerEdit`, `edit_trackers`, `TrackerBatch` | One change to the effective initial batch and the commitment to its full order |
| `TrackerSite`, `tracker_sites`, `TrackerKey`, `tracker_key` | An authenticated slot, its display domain and protocol, and an opaque in-memory address key |
| `TrackerTiming`, `tracker_timing` | The last definite result and remaining wait on one writer |
| `TrackerStatus`, `ProfileClient::trackers` | On-demand domain, source batch and ordinal, control version and timing |

2027-01-01, macOS arm64. Local changes based on `3318c3a0`. These
checks used synthetic credentials, a controlled resolver and a loopback
proxy with no forwarding path. Durations below are whole test runs.

## Credentials

The [edit tests](../../adapters/ito-credentials/src/tests/trackers/edit.rs)
first failed to build with E0432 for the missing edit type. A first
implementation read the provider four times for a same-version change.
The asserted count was two. The [vault](../../adapters/ito-credentials/src/sources/edit.rs)
now reuses the authenticated inputs within that call. The counts were
two, three with a new encryption version, then two again.

The [batch checks](../../adapters/ito-credentials/src/tests/trackers/sites.rs)
rejected a damaged last entry, a different replay tag and an exchanged
namespace without returning earlier domains. Reordering, changing tiers
or rotating encryption preserved the same task's address key. A different
task or a different request target on the same host produced another key.
The [parser](../../adapters/ito-tracker/src/endpoint/site.rs) kept existing
literal addresses and single labels in their slots with an empty domain.
Debug output omitted the domain as well as ports, paths and credentials.

The 21 credential checks passed in 0.21 s. They also covered explicit
deletion of the last source, duplicate input, a replacement colliding
with another slot, preservation of other roles and tiers, the
[source limit and a missing write key](../../adapters/ito-credentials/src/tests/trackers/edit/admission.rs).
The three [key examples](../../crates/ito-ports/src/network/tracker.rs)
passed, including rejection of field access and debug formatting.

## Scheduling

With ordinal-only scheduling, moving the second public tracker to the
first position allowed another send while 99 seconds remained. A
different address at the old ordinal inherited the previous delay.
The [clock tests](../../crates/ito-runtime/src/scheduler/tracker/tests.rs)
now see the 99-second wait and the original completion history at the
new position. Returning to the old position still waits. An unrelated
address starts with no result or wait. Private and metadata slots keep
their original writer and ordinal checks.

The [same reservation](../../crates/ito-runtime/src/scheduler/tracker/attempt.rs)
supplies both the delay and the last definite response. An interrupted
handoff retained a previous rejection and consumed the new wire interval.
A disconnected replacement route reported 36 seconds of its minimum
at time 14. A subsequent observation with a peer reported 84 seconds
of the regular interval at time 16. After 2,048 entries the next address
was refused one second before expiry and admitted at expiry. The table
stayed at 2,048. All 11 scheduling and handoff tests passed in 0.17 s.

On 2027-01-01, macOS arm64, local changes over `98a52e2b`, the stricter
capacity test first saw `Tracker(Limit)` instead of `Storage(Busy)`.
The [scheduler](../../crates/ito-runtime/src/scheduler/tracker.rs)
now refuses the 2,049th address as local contention before issuing a send
permit. It leaves the new address unscheduled and all 2,048 successes
intact. The same address obtains a permit at expiry. All six clock tests
passed in 0.17 s. The [transport control](../../tests/contracts/selection/discovery/limits.rs)
returned `Tracker(Limit)` after exactly one admitted call, handed off
no peers and returned all scheduler capacity. All eight discovery limit
tests passed in 6.71 s. Both checks used local clocks and synthetic replies.

In the same checkout, [two clock comparisons](../../adapters/ito-credentials/src/tests/trackers/sites.rs)
first failed at `key == same` after changing only the HTTP scheme's case
or supplying the default UDP path. A [replacement](../../adapters/ito-credentials/src/tests/trackers/edit.rs)
also lost its timing key after changing only the scheme's case.
The [HTTP](../../adapters/ito-tracker/src/http/tests.rs) and [UDP](../../adapters/ito-tracker/src/udp/tests.rs)
encoding controls confirmed identical request bytes for those spellings.
[TrackerSpelling](../../adapters/ito-tracker/src/endpoint/site.rs) supplies
offsets into the vault's original input and the same punctuation as the wire
encoders. Scheme and host case, the final DNS dot and equivalent ports preserve timing.
Personal queries, path case, distinct ports and protocols remain separate.
Replay still distinguishes the original bytes. The sandbox refused the
isolated keychain with code -50. With temporary keychain and loopback
access the two packages passed 27 and 64 tests in 0.20 s and 0.45 s,
plus four documentation tests and Clippy with warnings denied.

## Managed announcements

The [aggregate regression](../../crates/ito-profile/src/announce/status/tests.rs)
first returned `Some(Failed)` after removal where `None` was expected.
Acknowledging a different initial batch now drops those observations
and preserves the separate metadata results. The [send check](../../crates/ito-profile/src/announce/current/tests.rs)
refused a changed tag, ordinal, namespace or privacy before transport.
The [pool test](../../crates/ito-profile/src/announce/pool/tests.rs)
observed busy tasks both in the queue and on a worker. Cancelling a
queued job released its place. The [silent loopback test](../../crates/ito-profile/src/announce/current/tests/silent.rs)
cancelled one of four outstanding requests and closed the other three.

The [status tests](../../crates/ito-profile/src/status/trackers/tests.rs)
read an unavailable resolver result with a positive retry delay. Replacing
the caller while the provider was blocked discarded both a late success
and a late key error. Pausing during lookup retried at the new version.
Shutdown rejected a late answer and drained the reservation. All 20
managed checks passed in 5.12 s with loopback access.

## Public edit proposals

The [managed proposal tests](../../crates/ito-profile/src/client/trackers/tests.rs)
first failed to build with E0425 for the shared metainfo parser and
E0599 for the missing proposal method. The first positive fixture then
returned `Source(Invalid)` because its query used the reserved announcement
field `key`. Both paths now check that refusal and use a separate opaque
field for valid edits. Seven tests passed in 1.03 s with changes based on
`98a52e2b`.

The [proposal](../../crates/ito-profile/src/client/trackers.rs) shared one
metainfo admission with its caller. The [parser](../../crates/ito-profile/src/client/selection.rs)
rejected a substituted content ID. A private task rejected even an HTTPS
replacement on the original host before reading keys. On a public task,
the proposed addition, replacement, duplicate and removal left the
stored task and original envelopes unchanged. A lost or substituted replay
key prevented even a duplicate proposal.

Changing grants during initial key insertion stopped the proposal before
sealing. The next caller reused the two published keys. With an existing
batch, replacing a grant discarded both successful and failed lookups.
A new control version returned Busy and shutdown returned Closed. These
checks end before the outer command submits a task change.

## Reproduction and limits

```sh
cargo test --offline --locked -p ito-credentials -p ito-tracker --lib
cargo test --offline --locked -p ito-credentials -p ito-tracker --doc
cargo test --offline --locked -p ito-ports --doc -- network::tracker
cargo test --offline --locked -p ito-runtime --lib -- scheduler::tracker network::discovery
host=aarch64-apple-darwin
export CARGO_TARGET_DIR="$PWD/target/native/$host/debug/plain" ITO_LT_SANITIZER=""
cargo test --offline --locked --target "$host" -p ito-profile --features native --lib -- announce:: status::trackers::
cargo test --offline --locked --target "$host" -p ito-profile --features native --lib -- client::trackers::
```

Observations last for the writer lifetime and can expire under capacity
pressure. These checks cover no crash recovery of timing data. Private
replacement checks establish only the same HTTPS host, effective port
and original slot. They cannot establish site issuance or demonstrate
a live handover to newly issued credentials.
