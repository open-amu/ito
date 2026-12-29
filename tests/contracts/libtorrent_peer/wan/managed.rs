//! Only the application confirms the current network. The profile drives
//! transfer, verification, announcement, cancellation and clean closure.

#[path = "managed/private.rs"]
pub(super) mod private;
#[path = "managed/reconnect.rs"]
pub(super) mod reconnect;
#[path = "managed/subscription.rs"]
mod subscription;
#[path = "managed/tracker.rs"]
mod tracker;

use super::{ManagedDir, Peer, isolated, peer, poll, slots};
use ito_domain::{
    NetworkCapability::{HttpTracker, OutboundTcp},
    NetworkLimits,
};
use ito_ports::sources::{SourceError, SourceKind};
use ito_profile::{
    Activity, CreationStage, Discovery, FileId, KeySlot, KeyStore, KeyVersion, ManagedProfile,
    Metainfo, NetworkSettings, PrincipalId, ProfileClient, ProfileId, ProfileOptions, ReadStatus,
    Receipt, SecretKey, SelectionStatus, ShutdownState, TaskBlocker,
};
use std::{
    collections::{HashMap, hash_map::Entry},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tracker::{Tracker, outbound};

const WAIT: Duration = Duration::from_secs(15);
const PARTIAL: usize = peer::PREFIX_PIECES * peer::PIECE_BYTES;

#[derive(Default)]
struct Keys(Mutex<HashMap<(ProfileId, KeySlot), SecretKey>>);

impl KeyStore for Keys {
    fn load(&self, profile: ProfileId, slot: KeySlot) -> Result<SecretKey, SourceError> {
        self.0
            .lock()
            .expect("key store")
            .get(&(profile, slot))
            .map(|key| SecretKey::new(*key.as_bytes()))
            .ok_or(SourceError::KeyUnavailable)
    }

    fn insert(
        &self,
        profile: ProfileId,
        slot: KeySlot,
        key: &SecretKey,
    ) -> Result<(), SourceError> {
        let mut keys = self.0.lock().expect("key store");
        let Entry::Vacant(entry) = keys.entry((profile, slot)) else {
            return Err(SourceError::ProtectionFailed);
        };
        entry.insert(SecretKey::new(*key.as_bytes()));
        Ok(())
    }
}

fn options(db: &ManagedDir, root: &ManagedDir) -> ProfileOptions {
    ProfileOptions::new(db.path().join("tasks.db"), root.path()).keys(
        Arc::new(Keys::default()),
        KeyVersion::new(1).expect("version"),
    )
}

fn network() -> NetworkSettings {
    NetworkSettings::new(
        [OutboundTcp, HttpTracker].into(),
        NetworkLimits::new(16, 2_000_000, 1_000_000).expect("rates"),
    )
    .expect("HTTP and TCP")
}

fn client(profile: &ManagedProfile) -> ProfileClient {
    profile
        .client(PrincipalId::new(1).expect("local owner"))
        .expect("client")
}

fn file() -> FileId {
    FileId::new(1).expect("single file")
}

fn accepted(mut submit: impl FnMut() -> Result<Receipt, ito_profile::ProfileError>) -> Receipt {
    poll("admission budget", || match submit() {
        Ok(receipt) => Some(receipt),
        Err(ito_profile::ProfileError::Storage(ito_ports::store::StoreFailure::Busy)) => None,
        Err(error) => panic!("unexpected admission failure: {error:?}"),
    })
}

fn select(client: &ProfileClient, tracker: &Tracker) -> Receipt {
    select_from(client, &peer::metainfo(), &tracker.url())
}

fn select_from(client: &ProfileClient, metadata: &[u8], endpoint: &str) -> Receipt {
    let (info, mut sources) = Metainfo::extract(metadata).expect("torrent");
    sources
        .push(SourceKind::Tracker, 0, endpoint)
        .expect("only source");
    let add = client.request().expect("create key");
    let first = accepted(|| client.create(add, &info, &sources));
    let select = client.request().expect("select key");
    accepted(|| client.select(select, first.task, first.control_version, &[file()]))
}

fn ready(client: &ProfileClient, accepted: Receipt) {
    poll("local verification without a network grant", || {
        let view = client.task_view(accepted.task).expect("task");
        let task = view.record;
        assert_eq!(task.control_version, accepted.control_version);
        (task.creation == CreationStage::Bound
            && matches!(task.selection, Some(SelectionStatus::Confirmed(_)))
            && task.completion().is_some()
            && !task.paused
            && view.status.activity == Activity::Blocked(TaskBlocker::NetworkConfirmation))
        .then_some(())
    });
}

#[test]
fn isolated_wan_managed_reopen_requires_confirmation_before_contacting_the_tracker_again() {
    if !isolated() || std::env::var_os("ITO_WAN_NETEM").is_some() {
        return;
    }
    let _slot = slots::Slot::acquire();
    reopen(Playback::AfterCompletion);
    reopen(Playback::AtAnnouncement);
    reopen(Playback::DuringRequest);
    eprintln!("ITO_LINK managed_profile=passed");
}

enum Playback {
    AfterCompletion,
    AtAnnouncement,
    DuringRequest,
}

fn reopen(playback: Playback) {
    let db = ManagedDir::new().expect("database directory");
    let root = ManagedDir::new().expect("root");
    let options = options(&db, &root);
    let cold = outbound();
    let mut first = ManagedProfile::create(options.clone()).expect("create profile");
    let original = client(&first);
    let tracker = Tracker::new();
    let partial = Peer::partial();
    let accepted = select(&original, &tracker);
    let expected = peer::payload();
    ready(&original, accepted);
    tracker.quiet();
    assert_eq!(outbound(), cold);
    let prior = first
        .configure_network(network(), Default::default())
        .expect("first grant");
    let announced = tracker.answer(&partial);
    let mut reader = original
        .open_reader(accepted.task, file())
        .expect("first reader");
    let mut prefix = vec![0; PARTIAL];
    assert_eq!(reader.read_at(0, &mut prefix, WAIT), Ok(ReadStatus::Ready));
    assert_eq!(prefix, expected[..PARTIAL]);
    assert_eq!(partial.peer_id(), Some(announced));
    reader.close().expect("release first reader");
    assert_eq!(first.close(WAIT), Ok(ShutdownState::Clean));
    assert!(outbound().0 > cold.0);
    let port = partial.port();
    assert_eq!(partial.finish(), PARTIAL);
    let old_candidate = Tracker::bind(port);
    let (seed, gate) = if matches!(playback, Playback::DuringRequest) {
        let (seed, requested, release) = Peer::held_seed();
        (seed, Some((requested, release)))
    } else {
        (Peer::resume(), None)
    };
    let quiet = outbound();
    let mut second = ManagedProfile::open(options.expected(first.profile_id())).expect("reopen");
    let current = client(&second);
    ready(&current, accepted);
    let mut reader = current
        .open_reader(accepted.task, file())
        .expect("new reader");
    let mut buffer = vec![0; expected.len()];
    assert_eq!(
        reader.read_at(0, &mut buffer[..PARTIAL], WAIT),
        Ok(ReadStatus::Ready)
    );
    assert_eq!(buffer[..PARTIAL], expected[..PARTIAL]);
    assert_eq!(
        reader.read_at(
            PARTIAL as i64,
            &mut buffer[PARTIAL..],
            Duration::from_millis(100)
        ),
        Ok(ReadStatus::TimedOut)
    );
    assert!(buffer[PARTIAL..].iter().all(|&byte| byte == 0));
    tracker.quiet();
    old_candidate.quiet();
    assert_eq!(seed.peer_id(), None);
    assert_eq!(seed.bytes(), 0);
    assert_eq!(outbound(), quiet);
    let updates = matches!(playback, Playback::AfterCompletion)
        .then(|| subscription::baseline(&current, accepted));
    let fresh = second
        .configure_network(network(), Default::default())
        .expect("confirm again");
    assert_eq!(fresh.policy(), prior.policy());
    let announced = tracker.answer(&seed);
    if let Some((requested, release)) = gate {
        // The first ordinary request is on the wire. Seek to a different
        // missing piece with all replies still in flight, then read through
        // the whole download. A displaced request must have a matching cancel.
        let pending = requested.recv_timeout(WAIT).expect("ordinary request");
        let offset = if pending == peer::PREFIX_PIECES {
            PARTIAL + peer::PIECE_BYTES
        } else {
            PARTIAL
        };
        assert_eq!(
            reader.read_at(offset as i64, &mut [0], Duration::from_millis(500)),
            Ok(ReadStatus::TimedOut)
        );
        release.send(()).expect("release in-flight reply");
    } else if let Some(updates) = updates {
        subscription::downloaded(updates, accepted, expected.len());
        poll("verified completion without playback", || {
            current
                .task_view(accepted.task)
                .expect("observation")
                .record
                .completion()
                .filter(|value| value.all_verified())
        });
    }
    assert_eq!(reader.read_at(0, &mut buffer, WAIT), Ok(ReadStatus::Ready));
    assert_eq!(buffer, expected);
    assert_eq!(seed.peer_id(), Some(announced));
    reader.close().expect("close playback");
    assert_eq!(second.close(WAIT), Ok(ShutdownState::Clean));
    let (bytes, repeated) = seed.finish_resume();
    if matches!(playback, Playback::AfterCompletion) {
        assert_eq!(repeated, 0);
    }
    assert_eq!(
        bytes,
        expected.len() - PARTIAL + repeated * peer::PIECE_BYTES
    );
    old_candidate.quiet();
    assert!(outbound().0 > quiet.0);
}

#[test]
fn isolated_wan_four_silent_announces_do_not_delay_managed_removal_or_close() {
    if !isolated() || std::env::var_os("ITO_WAN_NETEM").is_some() {
        return;
    }
    let _slots = std::array::from_fn::<_, 4, _>(|_| slots::Slot::acquire());
    // Removal can invalidate a sibling's tracker grant while the shared
    // network frontier settles. Test close against a fresh set of four
    // outstanding requests, independent of how many survived that change.
    silent_announces(true);
    silent_announces(false);
    eprintln!("ITO_LINK managed_announce=passed");
}

fn silent_announces(remove_first: bool) {
    let db = ManagedDir::new().expect("database directory");
    let root = ManagedDir::new().expect("root");
    let mut profile = ManagedProfile::create(options(&db, &root)).expect("create");
    let owner = client(&profile);
    let stations = std::array::from_fn::<_, 4, _>(|_| Tracker::new());
    let accepted = stations.each_ref().map(|tracker| select(&owner, tracker));
    for receipt in accepted {
        ready(&owner, receipt);
    }
    profile
        .configure_network(network(), Default::default())
        .expect("confirm");
    let sockets = Tracker::silent_group(&stations);
    let started = Instant::now();
    if remove_first {
        let first = accepted[0];
        owner
            .remove(
                owner.request().expect("remove key"),
                first.task,
                first.control_version,
            )
            .expect("remove");
        poll("release under four outstanding requests", || {
            assert!(started.elapsed() < WAIT, "removal waited for the tracker");
            owner
                .task_view(first.task)
                .expect("task")
                .record
                .released
                .then_some(())
        });
        sockets[0].withdrawn();
    }
    assert_eq!(profile.close(WAIT), Ok(ShutdownState::Clean));
    for socket in &sockets {
        socket.withdrawn();
    }
    let limit = if remove_first { 2 * WAIT } else { WAIT };
    assert!(
        started.elapsed() < limit,
        "operation waited for the tracker"
    );
}
