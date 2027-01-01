# Sources, credentials, trackers and discovery

## Entry

- Port: [sources.rs](../../crates/ito-ports/src/sources.rs) (`SourceVault`, `SourceStore`), [network/tracker.rs](../../crates/ito-ports/src/network/tracker.rs)
- Runtime: [files/sources.rs](../../crates/ito-runtime/src/files/sources.rs) (`create`, `create_with_metainfo`), [files/sources/metadata.rs](../../crates/ito-runtime/src/files/sources/metadata.rs) (`supplement`), [network/discovery.rs](../../crates/ito-runtime/src/network/discovery.rs) (`announce`)
- [sources/metainfo.rs](../../crates/ito-ports/src/sources/metainfo.rs) separates the routing-free envelope, its content ID and the legacy supply contract from credentials.
- [Registration](../../adapters/ito-sqlite/src/sources/metainfo/registration.rs) checks the live claim and finds the original manifest even after a refused choice. [Legacy supply](../../adapters/ito-sqlite/src/sources/metainfo/supply.rs) compares the complete layout before attaching bytes.
- [Version publication](../../crates/ito-profile/src/shared/keys.rs) and [reservation](../../adapters/ito-sqlite/src/keys.rs)
  under the same [admission](../../crates/ito-runtime/src/scheduler/metainfo.rs) as [add](../../crates/ito-runtime/src/files/add.rs)
- Vault: [sources.rs](../../adapters/ito-credentials/src/sources.rs) (`Vault`), [keys.rs](../../adapters/ito-credentials/src/keys.rs) (`KeyStore`), one file per platform store
- Transport handoff: [trackers.rs](../../adapters/ito-credentials/src/trackers.rs) (`Vault::tracker_sites`, `Trackers::announce`)
- Managed announcements: [slot rotation](../../crates/ito-profile/src/announce.rs), [bounded workers](../../crates/ito-profile/src/announce/pool.rs), [shutdown checks](../../crates/ito-profile/src/announce/current.rs)
- Private handoff: [per-writer tracker](../../drivers/ito-libtorrent/src/backend/transfer/network/tracker/private.rs), [failure classification](../../crates/ito-engine/src/network/tracker.rs)
- Client: [ito-tracker](../../adapters/ito-tracker/src/lib.rs) (`Client::announce`)
- HTTPS: [TLS selection](../../adapters/ito-tracker/src/tls.rs), [Windows proxy trust](../../adapters/ito-wintrust-sys/src/lib.rs) and its [checked patch](../../adapters/ito-wintrust-sys/build.rs)
- Extraction from user input: [magnet.rs](../../drivers/ito-libtorrent/src/sources/magnet.rs), [metainfo.rs](../../drivers/ito-libtorrent/src/sources/metainfo.rs)
- Discovery: DHT in [backend/discovery.rs](../../drivers/ito-libtorrent/src/backend/discovery.rs), local peers in [backend/local.rs](../../drivers/ito-libtorrent/src/backend/local.rs), NAT-PMP in [backend/mapping.rs](../../drivers/ito-libtorrent/src/backend/mapping.rs)
- [Probe and leases](../../drivers/ito-libtorrent/src/backend/mapping/exchange.rs) share the authorized socket. [Measurement](../../drivers/ito-libtorrent/src/backend/transfer/network/measurement.rs) withdraws a refused mapping. [Managed fallback](../../crates/ito-profile/src/session/network/listening.rs) requires confirmed closure.

- [Task edits](task-management.md) connect the [credential batch writer](../../adapters/ito-credentials/src/sources/edit.rs),
  the [effective SQLite reader](../../adapters/ito-sqlite/src/sources/trackers.rs)
  and [authenticated status](../../crates/ito-profile/src/status/trackers.rs).

## Owns

Seal tracker URLs before persistence, authenticate the batch and hand one target to the
concrete client per request. Route peers found by trackers, DHT, PEX or local discovery.

## Must not break

- Keep decrypted addresses in the vault and concrete client. The status call exposes
  only the authenticated domain. No URL, passkey, numeric address or reply text may escape.
- [Managed announcement status](../../crates/ito-profile/src/announce/status.rs) belongs to one
  [network and control version](../../crates/ito-profile/src/session/network.rs).
  [Renewing the owner's grant](../../crates/ito-profile/src/announce/tests/authorization.rs)
  may change neither version. Check that grant again before publishing lookup or tracker results.
  Locked keys take precedence.
- [Timing](../../crates/ito-runtime/src/scheduler/tracker.rs) belongs to a writer.
  For public initial trackers the vault keys the last definite result and the interval by
  [request spelling](../../adapters/ito-tracker/src/endpoint/site.rs). A different ordinal
  or encryption slot cannot shorten the interval. Keep fixed batch and slot identities
  for private and metadata sources. A full table defers new work before any send.
- Clear the initial batch explicitly. Never fall back to creation addresses after a clear.
  Use the observed version for slot changes. Wait for outstanding announcements to settle.
- [Route renewal](../decisions/tracker-renewal.md) requires a newer grant and zero connections
  observed during [inspection](../../crates/ito-runtime/src/network/session/inspection.rs).
  Recheck the [wire identity](../../crates/ito-runtime/src/network/discovery/request.rs)
  and the active private slot. Waiting for a minimum never establishes a site failure.
- [Remember](driver.md) only accepted public tracker, DHT and PEX candidates. Never retain
  local neighbours across networks. A changed proxy discards the old addresses even through
  a closed intermediate grant. Recheck origin, listener families and public scope before use.
- A [peer offer](../../crates/ito-runtime/src/network/discovery/offer.rs) may retry local contention
  before delivery. Revalidate the grant and cancellation each time. At most four attempts start
  within 10 ms. Never repeat the announcement or a possibly delivered batch.
- The [private slot](../decisions/private-tracker-switch.md) outlives the managed cursor.
  The [scheduler](../../crates/ito-runtime/src/scheduler/tracker.rs) remembers one timeout
  per binding and slot on that route. Revalidate a site failure on the current grant. Verify withdrawal and a newer grant before
  another site can receive a request. Desktop [startup](../../crates/ito-profile/src/profile/startup.rs)
  attempts platform trust. Missing roots block HTTPS alone. See the [Linux test](../../tests/contracts/libtorrent/profile/keys/trust.rs).
  A blocked private endpoint stays blocked even when another slot works.
- The native session never receives a tracker URL. It gets numeric candidates only.
- [Confirmed insertion](../decisions/managed-keys.md) precedes publication. A restored backup
  may be older than the lost replay slot. Never provision from its absence.
- A lost key is never regenerated. Replay and encryption keys are separate slots, inserts never overwrite.
- [System DNS](../decisions/system-dns.md) keeps two [calls](../../crates/ito-profile/src/resolver/lookup.rs)
  per options family and a [cache](../../crates/ito-profile/src/resolver.rs) per open.
  [Pending DNS](../../crates/ito-runtime/src/network/discovery.rs) does not count as an attempt.
- Recheck the grant after [vault access](../../adapters/ito-credentials/src/trackers.rs)
  and [resolution](../../adapters/ito-tracker/src/lib.rs), even on failure.
  Withdrawal cancels the result before classifying a key, route or site error.
- [Resolve](../../adapters/ito-tracker/src/endpoint.rs) checks the complete answer set before pinning
  one address. Keep [an empty set distinct from a cache miss](../../tests/contracts/selection/discovery/private.rs).
  [SOCKS5](../../adapters/ito-tracker/src/http/proxy.rs) separates destination failures from local
  proxy failures under the [switching decision](../decisions/private-tracker-switch.md).
- No redirects, cookies, connection reuse, system proxy or decompression. One deadline covers every step.
- With a proxy, no path falls back to a direct connection. Select the verifier after checking the final proxy
  binding. Only Windows proxy HTTPS uses the cache-only verifier. Do not retry an incomplete chain online.
- [Shared discovery](../decisions/shared-discovery.md) uses a separate
  [family](../../drivers/ito-libtorrent/src/backend/discovery/service/family.rs).
  Transfer sessions keep DHT off. Return each permit synchronously.
  Replacing a family removes its suggestions without withdrawing TCP.
  Keep the [bootstrap](../../crates/ito-profile/src/shared/discovery.rs)
  result separate from the caller's authority. Confirm the scope and
  policy again after DNS and before installation. Explicit confirmation
  invalidates even a pending probe on an unchanged network version.
  [Routes](../../drivers/ito-libtorrent/src/backend/discovery/routes.rs)
  release contact slots before increasing the other family's allocation.
  [Poll](../../drivers/ito-libtorrent/src/backend/transfer/network/discovery.rs)
  with the verified listener only after activation. Fence the old port
  before rebinding, even if the lookup continues. See the
  [dual-stack checks](../evidence/dht-announcements.md).
- [Combine sources](../../crates/ito-profile/src/status/discovery.rs)
  only for a current network review. Expire negotiated PEX with the
  original swarm sample. Never infer authenticated tracker protocols
  from another source's success.
- A bencoded `info` is never re-encoded. Keep the full content ID.
  The [wire topic](../decisions/wire-topic.md) goes to
  [DHT](../../drivers/ito-libtorrent/src/backend/transfer/network/discovery.rs)
  and [announcements](../../native/ito-lt-sys/cpp/torrent/tracker.cpp).
  The independently selected handshake must agree. See the
  [three routes](../../tests/contracts/libtorrent_peer/wan/discovery/v2.rs).

Limits: 128 sources of 4 KiB, 128 peers per reply, 4 concurrent announces per client, 45 seconds
per announce, 8 seconds for the first TCP hop, 64 KiB per body.

## Tests

- [Authenticated names and edit timing](../evidence/tracker-edits.md)
  and [preservation of the original input](../evidence/task-sources.md)

- [Shared DHT and PEX](../evidence/shared-discovery.md), [interrupted confirmation](../../tests/faults/profile/network.rs)
  and [late bootstrap](../../crates/ito-profile/src/profile/network/tests/dht/late.rs)
- [files/sources.rs](../../tests/contracts/files/sources.rs), [files/credentials.rs](../../tests/contracts/files/credentials.rs), unit tests in both adapters
- [Concurrent and healthy slots](../../tests/contracts/selection/discovery/private.rs), [socket withdrawal](../../tests/contracts/libtorrent_peer/wan/tls/switch.rs) and [managed failover](../../tests/contracts/libtorrent_peer/wan/managed/private.rs)
- [Task cancellation and worker failure](../../crates/ito-profile/src/announce/pool/tests.rs), [late tracker response](../../crates/ito-profile/src/announce/current/tests.rs)
- [Profile defaults and rotation](../evidence/profile-defaults.md) cover stalls, kills and backups.
- [Locked keys and a refused lookup](../../tests/contracts/libtorrent/profile/keys.rs) verify that only the affected session reports blocked discovery.
- [Skipped attempts and retry](../../crates/ito-profile/src/announce/status/tests.rs), [route changes](../../crates/ito-profile/src/session/network/tests.rs)
- [Driver contention after a reply](../../crates/ito-runtime/src/network/discovery/offer/tests.rs)
- [Replacement grants, minimums and backoff](../../tests/contracts/selection/discovery/reopen.rs)
- [Admission and replay](../../tests/contracts/files/metainfo.rs), [extraction](../../tests/contracts/libtorrent/sources/metainfo.rs), [killed host](../../tests/faults/managed/metainfo.rs)
- [Missing legacy metainfo after a kill](../../tests/faults/profile/legacy.rs), [refused choice across retirement](../../tests/faults/profile/legacy/rejected.rs)
- Crash: [keychain.rs](../../tests/faults/keychain.rs) with rotation, [managed/sources.rs](../../tests/faults/managed/sources.rs)
- [Windows SOCKS5 handshake](../../adapters/ito-tracker/src/http/proxy/tests/loopback/tls/windows.rs),
  [temporary trust and signed revocation](../../adapters/ito-wintrust-sys/src/tests.rs),
  [certificate URL checks](../../adapters/ito-wintrust-sys/src/tests/retrieval.rs)
- Platform TLS and stores: `./tools/check.sh platform TARGET --exercise`
