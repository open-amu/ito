//! A final response may race a shutdown or retirement at any authorization
//! check. Even a transport that replies after cancellation loses its result.

mod silent;

use super::*;
use ito_domain::{SourceId, TaskId};
use ito_ports::{
    network::{PeerFamilies, TrackerEvent, TrackerProtocol},
    sources::{SealedEntry, SealedSources, SourceBinding, SourceKind},
    store::ProfileId,
};

struct LateReply<'a>(&'a AtomicBool);

impl TrackerClient for LateReply<'_> {
    fn announce(
        &self,
        _: TrackerSources<'_>,
        _: u16,
        _: &Announce,
        current: &dyn Fn() -> bool,
    ) -> Result<TrackerReply, TrackerError> {
        assert!(current());
        self.0.store(true, Ordering::Release);
        assert!(!current());
        Ok(TrackerReply {
            interval: 75,
            min_interval: 0,
            peers: Vec::new(),
        })
    }
}

fn request() -> Announce {
    Announce {
        privacy: ito_domain::SourcePrivacy::Public,
        port: None,
        proxy: None,
        families: PeerFamilies::Ipv4,
        protocol: TrackerProtocol::Https,
        info_hash: [1; 20],
        peer_id: [2; 20],
        key: 3,
        downloaded: 0,
        left: 1,
        uploaded: 0,
        event: TrackerEvent::Started,
        num_want: 1,
    }
}

#[test]
fn a_reused_ordinal_cannot_send_after_any_change_to_its_verified_batch() {
    use ito_domain::ManifestId;
    use ito_ports::sources::SealedMetadata;
    let binding = SourceBinding {
        profile: ProfileId::new(1).expect("profile"),
        task: TaskId::new(2).expect("task"),
        source: SourceId::new(3).expect("source"),
    };
    let sealed = |tag| {
        let entry = SealedEntry::new(SourceKind::Tracker, 0, vec![1]).expect("sealed");
        SealedSources::new(binding, tag, vec![entry]).expect("batch")
    };
    let old = sealed([1; 32]);
    let new = sealed([2; 32]);
    let metadata = SealedMetadata::new(ManifestId::new(9).expect("manifest"), sealed([1; 32]))
        .expect("metadata");
    let key = TrackerKey::new([3; 32]);
    let cancelled = AtomicBool::new(false);
    let client = Current {
        transport: &LateReply(&cancelled),
        closing: &AtomicBool::new(false),
        cancelled: &cancelled,
        selected: Some((TrackerBatch::of(Some(&old)), key, NonZeroU16::MIN)),
    };
    assert!(client.tracker_key() == Some(key));
    let mut private = request();
    private.privacy = SourcePrivacy::Private;
    let public = request();
    for (batch, ordinal, sent) in [
        (TrackerSources::Initial(&new), 1, &public),
        (TrackerSources::Initial(&old), 2, &public),
        (TrackerSources::Metadata(&metadata), 1, &public),
        (TrackerSources::Initial(&old), 1, &private),
        (TrackerSources::Initial(&new), 1, &public),
    ] {
        assert_eq!(
            client.announce(batch, ordinal, sent, &|| true).err(),
            Some(TrackerError::Cancelled)
        );
        assert!(!cancelled.load(Ordering::Acquire));
    }
    assert_eq!(
        client
            .announce(TrackerSources::Initial(&old), 1, &public, &|| true)
            .err(),
        Some(TrackerError::Cancelled)
    );
    assert!(cancelled.load(Ordering::Acquire));
}

#[test]
fn closing_or_retiring_withdraws_the_next_wait_and_discards_late_replies() {
    let binding = SourceBinding {
        profile: ProfileId::new(1).expect("profile"),
        task: TaskId::new(2).expect("task"),
        source: SourceId::new(3).expect("source"),
    };
    let entry = SealedEntry::new(SourceKind::Tracker, 0, vec![1]).expect("sealed");
    let batch = SealedSources::new(binding, [0; 32], vec![entry]).expect("batch");
    let request = request();
    for profile in [true, false] {
        let closing = AtomicBool::new(false);
        let cancelled = AtomicBool::new(false);
        let transport = LateReply(if profile { &closing } else { &cancelled });
        let client = Current {
            transport: &transport,
            closing: &closing,
            cancelled: &cancelled,
            selected: None,
        };
        let send =
            |grant: bool| client.announce(TrackerSources::Initial(&batch), 1, &request, &|| grant);
        assert!(!client.is_cancelled());
        assert_eq!(send(false).err(), Some(TrackerError::Cancelled));
        assert_eq!(send(true).err(), Some(TrackerError::Cancelled));
        assert!(client.is_cancelled());
        assert_eq!(send(true).err(), Some(TrackerError::Cancelled));
    }
}
