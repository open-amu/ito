//! Change the grant during protocol discovery. The worker must drop both
//! success and failure from old requests and keep trying under the new grant.

use super::*;
use crate::{
    Activity, AddOptions, Discovery, DiscoveryIssue, KeySlot, KeyStore, MAX_DNS_ANSWERS,
    NetworkCapability::{HttpTracker, OutboundTcp},
    NetworkLimits, NetworkSettings, ProfileId, Resolver, SecretKey, ShutdownState, Torrent,
    fixture::{TORRENT, eventually, host_id, profile_with},
};
use std::{
    collections::HashMap,
    net::Ipv4Addr,
    sync::{Mutex, mpsc},
};

const LIMIT: Duration = Duration::from_secs(45);

#[derive(Default)]
struct Keys {
    stored: Mutex<HashMap<KeySlot, SecretKey>>,
    requests: Mutex<Option<mpsc::Sender<mpsc::Sender<bool>>>>,
    resolved: AtomicBool,
}

impl KeyStore for Keys {
    fn load(&self, _: ProfileId, slot: KeySlot) -> Result<SecretKey, SourceError> {
        let gate = self.requests.lock().expect("gate").clone();
        if matches!(slot, KeySlot::Encryption(_))
            && let Some(send) = gate
        {
            let (reply, wait) = mpsc::channel();
            send.send(reply).expect("lookup");
            if !wait.recv_timeout(LIMIT).expect("key response") {
                return Err(SourceError::KeyUnavailable);
            }
        }
        self.stored
            .lock()
            .expect("keys")
            .get(&slot)
            .map(|key| SecretKey::new(*key.as_bytes()))
            .ok_or(SourceError::KeyUnavailable)
    }

    fn insert(&self, _: ProfileId, slot: KeySlot, key: &SecretKey) -> Result<(), SourceError> {
        let old = self
            .stored
            .lock()
            .expect("keys")
            .insert(slot, SecretKey::new(*key.as_bytes()));
        assert!(old.is_none());
        Ok(())
    }
}

impl Resolver for Keys {
    fn lookup(&self, _: &str, _: &mut [Ipv4Addr; MAX_DNS_ANSWERS]) -> Result<usize, TrackerError> {
        self.resolved.store(true, Ordering::Release);
        Err(TrackerError::Busy)
    }
}

#[test]
fn reauthorization_during_a_lookup_discards_the_warning_and_retries_under_the_new_grant() {
    let keys = Arc::new(Keys::default());
    let (_sessions, _temp, profile, mut app) =
        profile_with(|options| options.keys(keys.clone()).resolver(keys.clone()));
    let url = "http://test.invalid/announce";
    let mut bytes = format!("d8:announce{}:{url}", url.len()).into_bytes();
    bytes.extend_from_slice(&TORRENT[1..]);
    let torrent = Torrent::parse(&bytes).expect("tracker");
    let task = app
        .add(host_id(), &torrent, AddOptions::default())
        .expect("task")
        .task;
    let settings = NetworkSettings::new(
        [HttpTracker, OutboundTcp].into(),
        NetworkLimits::new(Some(16), Some(65536), Some(8192)).expect("budget"),
    )
    .expect("allow tracker");
    let (send, requests) = mpsc::channel();
    *keys.requests.lock().expect("gate") = Some(send);
    profile
        .configure_network(settings, Default::default())
        .expect("authorize");
    // A session publishes between successive turns. Verify both late
    // answers while the next turn is still waiting for its key.
    for available in [false, true] {
        let reply = requests.recv_timeout(LIMIT).expect("lookup");
        let old = app.scope();
        app = profile.client(old.principal).expect("renew");
        assert_ne!(old, app.scope());
        reply.send(available).expect("late reply");
    }
    let current = requests.recv_timeout(LIMIT).expect("current lookup");
    let status = app.task_view(task).expect("current task").status;
    // No source protocol is authenticated for the current grant yet.
    assert_eq!(status.discovery, Discovery::Off);
    assert_eq!(status.activity, Activity::Transferring);
    assert_eq!(status.network, None);
    assert!(!keys.resolved.load(Ordering::Acquire));
    current.send(false).expect("current refusal");
    let retry = requests.recv_timeout(LIMIT).expect("retry");
    eventually(|| {
        app.task_view(task).expect("locked").status.discovery
            == Discovery::Failed(DiscoveryIssue::Keys)
    });
    *keys.requests.lock().expect("gate") = None;
    retry.send(true).expect("unlocked");
    eventually(|| {
        let status = app.task_view(task).expect("current").status;
        keys.resolved.load(Ordering::Acquire)
            && status.discovery == Discovery::Active
            && status.network.is_some()
    });
    assert_eq!(profile.shutdown(LIMIT), Ok(ShutdownState::Clean));
}
