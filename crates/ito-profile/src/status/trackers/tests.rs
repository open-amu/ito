//! Domain and timing reads must end under the same authority as the
//! lookup. A blocked provider must discard a reply after grant withdrawal
//! or shutdown.

use super::*;
use crate::{
    AddOptions, KeySlot, KeyStore, MAX_DNS_ANSWERS,
    NetworkCapability::{HttpTracker, OutboundTcp},
    NetworkLimits, NetworkSettings, PrincipalId, ProfileId, Resolver, SecretKey, ShutdownState,
    SourceError, Torrent,
    fixture::{TORRENT, eventually, host_id, profile_with},
};
use std::{
    collections::HashMap,
    net::Ipv4Addr,
    num::NonZeroU16,
    sync::{Arc, Mutex, mpsc},
};

#[derive(Default)]
struct Keys {
    stored: Mutex<HashMap<KeySlot, SecretKey>>,
    request: Mutex<Option<mpsc::Sender<mpsc::Sender<bool>>>>,
}

impl KeyStore for Keys {
    fn load(&self, _: ProfileId, slot: KeySlot) -> Result<SecretKey, SourceError> {
        if matches!(slot, KeySlot::Encryption(_))
            && let Some(gate) = self.request.lock().expect("gate").take()
        {
            let (send, wait) = mpsc::channel();
            gate.send(send).expect("lookup");
            if !wait.recv().expect("answer") {
                return Err(SourceError::KeyUnavailable);
            }
        }
        self.stored
            .lock()
            .expect("store")
            .get(&slot)
            .map(|key| SecretKey::new(*key.as_bytes()))
            .ok_or(SourceError::KeyUnavailable)
    }

    fn insert(&self, _: ProfileId, slot: KeySlot, key: &SecretKey) -> Result<(), SourceError> {
        assert!(
            self.stored
                .lock()
                .expect("store")
                .insert(slot, SecretKey::new(*key.as_bytes()))
                .is_none()
        );
        Ok(())
    }
}

fn add(app: &ProfileClient) -> TaskId {
    let url = "http://Tracker.invalid:8443/opaque?token=secret";
    let mut bytes = format!("d8:announce{}:{url}", url.len()).into_bytes();
    bytes.extend_from_slice(&TORRENT[1..]);
    let torrent = Torrent::parse(&bytes).expect("tracker");
    app.add(host_id(), &torrent, AddOptions::default())
        .expect("add")
        .task
}

#[test]
fn a_public_announcement_and_its_status_observe_the_same_failure_and_backoff() {
    struct Unavailable;
    impl Resolver for Unavailable {
        fn lookup(
            &self,
            _: &str,
            _: &mut [Ipv4Addr; MAX_DNS_ANSWERS],
        ) -> Result<usize, TrackerError> {
            Err(TrackerError::Unavailable)
        }
    }
    let keys = Arc::new(Keys::default());
    let (_sessions, _temp, host, app) =
        profile_with(|options| options.keys(keys).resolver(Arc::new(Unavailable)));
    let task_id = add(&app);
    let settings = NetworkSettings::new(
        [HttpTracker, OutboundTcp].into(),
        NetworkLimits::new(Some(16), Some(65536), Some(8192)).expect("limits"),
    )
    .expect("allow tracker");
    host.configure_network(settings, Default::default())
        .expect("policy");
    eventually(|| {
        let sites = app.trackers(task_id).expect("authorized");
        assert_eq!(sites.len(), 1);
        sites[0].last == Some(Err(TrackerError::Unavailable))
            && sites[0].next.is_some_and(|delay| !delay.is_zero())
    });
    assert_eq!(
        host.shutdown(Duration::from_secs(15)),
        Ok(ShutdownState::Clean)
    );
}

#[test]
fn changing_intent_during_a_key_lookup_retries_the_read_at_the_new_version() {
    let keys = Arc::new(Keys::default());
    let (_sessions, _temp, host, app) = profile_with(|options| options.keys(keys.clone()));
    let task_id = add(&app);
    let version = app.task(task_id).expect("task").control_version();
    let (send, requests) = mpsc::channel();
    *keys.request.lock().expect("gate") = Some(send);
    let reader = app.clone();
    let handle = std::thread::spawn(move || reader.trackers(task_id));
    let reply = requests
        .recv_timeout(Duration::from_secs(15))
        .expect("lookup");
    let paused = app
        .pause(task_id, Some(version))
        .expect("edit during lookup");
    assert_ne!(paused, version);
    reply.send(false).expect("stale failure");
    let sites = handle.join().expect("reader").expect("new version");
    assert_eq!(sites.len(), 1);
    assert_eq!(sites[0].control_version, paused);
    assert_eq!(
        host.shutdown(Duration::from_secs(15)),
        Ok(ShutdownState::Clean)
    );
}

#[test]
fn shutdown_during_a_blocked_lookup_discards_the_result_and_releases_the_reservation() {
    let keys = Arc::new(Keys::default());
    let (_sessions, _temp, host, app) = profile_with(|options| options.keys(keys.clone()));
    let task_id = add(&app);
    let (send, requests) = mpsc::channel();
    *keys.request.lock().expect("gate") = Some(send);
    let handle = std::thread::spawn(move || app.trackers(task_id));
    let reply = requests
        .recv_timeout(Duration::from_secs(15))
        .expect("lookup");
    assert_eq!(host.shutdown(Duration::ZERO), Ok(ShutdownState::TimedOut));
    reply.send(true).expect("late reply");
    assert_eq!(handle.join().expect("reader"), Err(ProfileError::Closed));
    assert_eq!(
        host.shutdown(Duration::from_secs(15)),
        Ok(ShutdownState::Clean)
    );
}

#[test]
fn authorized_tracker_reads_disclose_only_the_domain_without_starting_network_activity() {
    let keys = Arc::new(Keys::default());
    let (_sessions, _temp, host, app) = profile_with(|options| options.keys(keys));
    let task_id = add(&app);
    let before = app.task(task_id).expect("visible");
    let other = host
        .client(PrincipalId::new(2).expect("other"))
        .expect("grant");
    assert_eq!(other.trackers(task_id), Err(ProfileError::Missing));
    for _ in 0..2 {
        let sites = app.trackers(task_id).expect("authenticated");
        assert_eq!(sites.len(), 1);
        let row = &sites[0];
        assert_eq!(row.slot, TrackerSlot::Initial(NonZeroU16::MIN));
        assert_eq!(row.domain, "tracker.invalid");
        assert_eq!(row.control_version, before.control_version());
        assert_eq!((row.last, row.next), (None, None));
        let debug = format!("{row:?}");
        assert!(
            !["invalid", "8443", "opaque", "secret"]
                .iter()
                .any(|field| debug.contains(field))
        );
    }
    assert_eq!(
        app.task(task_id).expect("current").control_version(),
        before.control_version()
    );
    host.revoke(app.scope().principal).expect("withdraw");
    assert_eq!(
        app.trackers(task_id),
        Err(ProfileError::Storage(StoreFailure::Unauthorized))
    );
    assert_eq!(
        host.shutdown(Duration::from_secs(15)),
        Ok(ShutdownState::Clean)
    );
    assert_eq!(app.trackers(task_id), Err(ProfileError::Closed));
}

#[test]
fn reauthorization_during_a_status_lookup_discards_both_a_domain_and_a_key_warning() {
    let keys = Arc::new(Keys::default());
    let (_sessions, _temp, host, mut app) = profile_with(|options| options.keys(keys.clone()));
    let task_id = add(&app);
    for available in [true, false] {
        let (send, requests) = mpsc::channel();
        *keys.request.lock().expect("gate") = Some(send);
        let reader = app.clone();
        let handle = std::thread::spawn(move || reader.trackers(task_id));
        let reply = requests
            .recv_timeout(Duration::from_secs(15))
            .expect("reading keys");
        app = host.client(app.scope().principal).expect("renewed");
        reply.send(available).expect("reply");
        assert_eq!(
            handle.join().expect("reader"),
            Err(ProfileError::Storage(StoreFailure::Unauthorized))
        );
    }
    assert_eq!(app.trackers(task_id).expect("current").len(), 1);
    assert_eq!(
        host.shutdown(Duration::from_secs(15)),
        Ok(ShutdownState::Clean)
    );
}
