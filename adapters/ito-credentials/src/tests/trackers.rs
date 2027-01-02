//! A selected entry must not leave the vault before all slots authenticate.

mod edit;
mod sites;

use super::*;
use ito_ports::network::{
    Announce, TrackerClient, TrackerError, TrackerEvent, TrackerProtocol, TrackerSources,
};
use std::time::Duration;

#[test]
fn site_protocols_require_the_whole_batch_in_its_own_namespace() {
    use ito_domain::ManifestId;
    use ito_ports::sources::SealedMetadata;
    use std::num::NonZeroU16;

    let keys = Keys::default();
    let vault = Vault::new(&keys, OWNER.profile, VERSION);
    let mut list = input();
    list.push(SourceKind::WebSeed, 0, "https://example.invalid/files/")
        .expect("seed");
    list.push(SourceKind::Tracker, 1, "HtTp://example.invalid/announce")
        .expect("http");
    list.push(SourceKind::Tracker, 2, "UDP://example.invalid:4200")
        .expect("udp");
    let protocols = vec![
        (NonZeroU16::MIN, TrackerProtocol::Https),
        (NonZeroU16::new(3).expect("third"), TrackerProtocol::Http),
        (NonZeroU16::new(4).expect("fourth"), TrackerProtocol::Udp),
    ];
    let observed = |sources: TrackerSources<'_>| {
        vault.tracker_sites(sources).map(|sites| {
            sites
                .into_iter()
                .map(|site| (site.ordinal, site.protocol))
                .collect::<Vec<_>>()
        })
    };
    let batch = attach(&vault, &list);
    assert_eq!(
        observed(TrackerSources::Initial(&batch)),
        Ok(protocols.clone())
    );
    let manifest = ManifestId::new(5).expect("manifest");
    let wrong = SealedMetadata::new(manifest, batch).expect("metadata");
    assert_eq!(observed(TrackerSources::Metadata(&wrong)), Err(REJECT));
    let tag = vault.metadata_tag(OWNER, manifest, &list).expect("tag");
    let sealed = vault.seal_sources(OWNER, &list, tag).expect("seal");
    let metadata = SealedMetadata::new(manifest, sealed).expect("metadata");
    assert_eq!(observed(TrackerSources::Metadata(&metadata)), Ok(protocols));

    let stale = vault.tag(OWNER, &input()).expect("different tag");
    let mixed = vault
        .seal_sources(OWNER, &list, stale)
        .expect("valid slots");
    assert_eq!(observed(TrackerSources::Initial(&mixed)), Err(REJECT));
}

fn request() -> Announce {
    Announce {
        privacy: ito_domain::SourcePrivacy::Public,
        port: None,
        proxy: None,
        families: ito_ports::network::PeerFamilies::Ipv4,
        protocol: TrackerProtocol::Http,
        info_hash: [1; 20],
        peer_id: [2; 20],
        key: 17,
        downloaded: 0,
        left: 1,
        uploaded: 0,
        event: TrackerEvent::Started,
        num_want: 1,
    }
}

#[test]
fn withdrawal_during_a_failed_key_lookup_discards_the_failure() {
    struct Locked(Cell<bool>);
    impl KeyStore for Locked {
        fn load(&self, _: ProfileId, _: KeySlot) -> Result<SecretKey, SourceError> {
            self.0.set(false);
            Err(SourceError::KeyUnavailable)
        }

        fn insert(&self, _: ProfileId, _: KeySlot, _: &SecretKey) -> Result<(), SourceError> {
            panic!("a reader cannot insert keys")
        }
    }
    let batch = attach(
        &Vault::new(&Keys::default(), OWNER.profile, VERSION),
        &input(),
    );
    let keys = Locked(Cell::new(true));
    let vault = Vault::reader(&keys, OWNER.profile);
    let client = ito_tracker::Client::new(Duration::from_secs(1)).expect("client");
    let route = vault.trackers(&client);
    let send = |current: &dyn Fn() -> bool| {
        route
            .announce(TrackerSources::Initial(&batch), 1, &request(), current)
            .err()
    };
    assert_eq!(send(&|| keys.0.get()), Some(TrackerError::Cancelled));
    assert!(!keys.0.get());
    assert_eq!(send(&|| true), Some(TrackerError::KeyUnavailable));
}

#[test]
fn only_a_verified_tracker_can_reach_the_client_and_unlock_may_lose_authority() {
    let keys = Keys::default();
    let vault = Vault::new(&keys, OWNER.profile, VERSION);
    let client = ito_tracker::Client::new(Duration::from_secs(1)).expect("bounded");
    let route = vault.trackers(&client);
    let mut list = input();
    list.push(SourceKind::WebSeed, 0, "http://example.invalid/files/")
        .expect("source");
    let batch = attach(&vault, &list);
    let send = |n, guard: &dyn Fn() -> bool| {
        route
            .announce(TrackerSources::Initial(&batch), n, &request(), guard)
            .err()
    };
    let before = keys.lookups.get();
    assert_eq!(send(1, &|| false), Some(TrackerError::Cancelled));
    assert_eq!(keys.lookups.get(), before);
    assert_eq!(
        send(1, &|| keys.lookups.get() == before),
        Some(TrackerError::Cancelled)
    );
    assert_eq!(keys.lookups.get(), before + 2);
    for n in [0, 2, 3] {
        assert_eq!(send(n, &|| true), Some(TrackerError::Invalid));
    }
    let foreign = Vault::new(&keys, ProfileId::new(1).expect("profile"), VERSION);
    assert_eq!(
        foreign
            .trackers(&client)
            .announce(TrackerSources::Initial(&batch), 1, &request(), &|| true)
            .err(),
        Some(TrackerError::Forbidden)
    );
}
