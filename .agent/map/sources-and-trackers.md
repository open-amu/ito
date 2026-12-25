# Sources, credentials, trackers and discovery

## Entry

- Port: [sources.rs](../../crates/ito-ports/src/sources.rs) (`SourceVault`, `SourceStore`), [network/tracker.rs](../../crates/ito-ports/src/network/tracker.rs)
- Runtime: [files/sources.rs](../../crates/ito-runtime/src/files/sources.rs) (`create`), [files/sources/metadata.rs](../../crates/ito-runtime/src/files/sources/metadata.rs) (`supplement`), [network/discovery.rs](../../crates/ito-runtime/src/network/discovery.rs) (`announce`)
- Vault: [sources.rs](../../adapters/ito-credentials/src/sources.rs) (`Vault`), [keys.rs](../../adapters/ito-credentials/src/keys.rs) (`KeyStore`), one file per platform store
- Client: [ito-tracker](../../adapters/ito-tracker/src/lib.rs) (`Client::announce`)
- Extraction from user input: [magnet.rs](../../drivers/ito-libtorrent/src/sources/magnet.rs), [metainfo.rs](../../drivers/ito-libtorrent/src/sources/metainfo.rs)
- Discovery: DHT in [backend/discovery.rs](../../drivers/ito-libtorrent/src/backend/discovery.rs), local peers in [backend/local.rs](../../drivers/ito-libtorrent/src/backend/local.rs), NAT-PMP in [backend/mapping.rs](../../drivers/ito-libtorrent/src/backend/mapping.rs)

## Owns

Sealing tracker URLs before they reach the database, decrypting exactly one of them for one
request, the outbound tracker client, and peers found by DHT, PEX or local discovery.

## Must not break

- Only the credentials adapter sees plaintext, and hands it straight to the concrete client. No URL, passkey, address or remote text leaves the call.
- The native session never receives a tracker URL. It gets numeric candidates only.
- A lost key is never regenerated. Replay and encryption keys are separate slots, inserts never overwrite.
- One DNS answer set is checked as a whole. One bad address refuses it. Then one address is pinned.
- No redirects, cookies, connection reuse, system proxy or decompression. One deadline covers every step.
- With a proxy, no path falls back to a direct connection.
- DHT runs in a separate discovery session. Transfer sessions keep it off.
- A bencoded `info` is never re-encoded. Its original bytes are its identity.

Limits: 128 sources of 4 KiB, 128 peers per reply, 4 concurrent announces per client, 45 seconds
per announce, 8 seconds for the first TCP hop, 64 KiB per body.

## Tests

- [files/sources.rs](../../tests/contracts/files/sources.rs), [files/credentials.rs](../../tests/contracts/files/credentials.rs), unit tests in both adapters
- Crash: [keychain.rs](../../tests/faults/keychain.rs) with rotation, [managed/sources.rs](../../tests/faults/managed/sources.rs)
- Platform stores: `./tools/check.sh platform TARGET`
