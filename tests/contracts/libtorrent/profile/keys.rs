//! A locked vault blocks discovery for its own tracker only. The cache
//! never supplies an address, including after the original key is unlocked.

#[path = "keys/add.rs"]
mod add;
#[path = "keys/rotation.rs"]
mod rotation;
#[cfg(target_os = "linux")]
#[path = "keys/trust.rs"]
mod trust;

use super::*;
use ito_domain::{
    NetworkCapability::{HttpTracker, OutboundTcp},
    NetworkLimits, NetworkSettings, TaskId,
};
use ito_ports::{network::TrackerError, sources::SourceError};
use ito_profile::{
    Discovery, DiscoveryIssue, KeySlot, KeyStore, KeyVersion, ProfileId, Resolver, SecretKey,
    TaskAction,
};
use std::{
    collections::{HashMap, hash_map::Entry},
    net::Ipv4Addr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

#[derive(Default)]
struct Keys {
    slots: Mutex<HashMap<(ProfileId, KeySlot), SecretKey>>,
    locked: AtomicBool,
    accesses: AtomicUsize,
    refused: AtomicUsize,
    queried: AtomicBool,
}

impl KeyStore for Keys {
    fn load(&self, profile: ProfileId, slot: KeySlot) -> Result<SecretKey, SourceError> {
        self.accesses.fetch_add(1, Ordering::Relaxed);
        if self.locked.load(Ordering::Acquire) {
            self.refused.fetch_add(1, Ordering::Release);
            return Err(SourceError::KeyUnavailable);
        }
        self.slots
            .lock()
            .expect("keys")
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
        self.accesses.fetch_add(1, Ordering::Relaxed);
        if self.locked.load(Ordering::Acquire) {
            self.refused.fetch_add(1, Ordering::Release);
            return Err(SourceError::KeyUnavailable);
        }
        let mut keys = self.slots.lock().expect("keys");
        let Entry::Vacant(free) = keys.entry((profile, slot)) else {
            return Err(SourceError::ProtectionFailed);
        };
        free.insert(SecretKey::new(*key.as_bytes()));
        Ok(())
    }
}

impl Resolver for Keys {
    fn lookup(
        &self,
        host: &str,
        _: &mut [Ipv4Addr; ito_tracker::MAX_DNS_ANSWERS],
    ) -> Result<usize, TrackerError> {
        assert_eq!(host, "tracker.invalid");
        self.queried.store(true, Ordering::Release);
        Err(TrackerError::Unavailable)
    }
}

fn with_tracker(bytes: &[u8], address: &str) -> Torrent {
    let mut input = format!("d8:announce{}:{address}", address.len()).into_bytes();
    input.extend_from_slice(&bytes[1..]);
    Torrent::parse(&input).expect("torrent with tracker")
}

fn create(app: &ProfileClient, tracker: bool) -> TaskId {
    let value = if tracker {
        with_tracker(&pieces::metadata(), "http://tracker.invalid/announce")
    } else {
        torrent()
    };
    app.add(host_id(), &value, only(2)).expect("create").task
}

#[test]
fn installing_a_provider_does_not_touch_keys_before_an_authorized_sourced_write() {
    let db = ManagedDir::new().expect("database");
    let root = ManagedDir::new().expect("root");
    let keys = Arc::new(Keys::default());
    let options = ProfileOptions::new(db.path().join("profile.db"), root.path()).keys(keys.clone());
    let profile = ManagedProfile::create(options.clone()).expect("create");
    assert!(
        keys.slots.lock().expect("keys").is_empty(),
        "created slots at startup"
    );
    let revoked = client(&profile);
    let current = client(&profile);
    let original = with_tracker(&pieces::metadata(), "https://tracker.invalid/announce");
    assert_eq!(
        revoked.add(host_id(), &original, only(2).paused()),
        Err(ito_profile::ProfileError::Storage(
            ito_profile::StoreFailure::Unauthorized
        ))
    );
    current
        .add(host_id(), &torrent(), only(2).paused())
        .expect("no sources");
    assert_eq!(
        profile.shutdown(Duration::from_secs(10)),
        Ok(ShutdownState::Clean)
    );
    let reopened = ManagedProfile::open(options).expect("reopen");
    assert!(keys.slots.lock().expect("keys").is_empty());
    assert_eq!(keys.accesses.load(Ordering::Acquire), 0);
    client(&reopened)
        .add(host_id(), &original, only(2).paused())
        .expect("first sources");
    assert_eq!(keys.slots.lock().expect("keys").len(), 2);
    assert_eq!(
        reopened.shutdown(Duration::from_secs(10)),
        Ok(ShutdownState::Clean)
    );
}

#[test]
fn a_locked_tracker_reports_unlock_until_the_same_keys_are_available_again() {
    let db = ManagedDir::new().expect("database");
    let root = ManagedDir::new().expect("root");
    let keys = Arc::new(Keys::default());
    let options = ProfileOptions::new(db.path().join("profile.db"), root.path());
    let configured = options.clone().keys(keys.clone()).resolver(keys.clone());
    let profile = ManagedProfile::create(configured).expect("create");
    let app = client(&profile);
    let tracked = create(&app, true);
    let plain = create(&app, false);
    let network = NetworkSettings::new(
        [OutboundTcp, HttpTracker].into(),
        NetworkLimits::new(Some(16), Some(65_536), Some(8_192)).expect("rates"),
    )
    .expect("tracker only");
    let confirm = |profile: &ManagedProfile, app: &ProfileClient| {
        for task_id in [tracked, plain] {
            eventually(|| {
                let view = app.task_view(task_id).expect("task");
                running(&view)
                    && view.status.activity == Activity::Blocked(TaskBlocker::NetworkConfirmation)
            });
        }
        profile
            .configure_network(network, Default::default())
            .expect("confirm");
    };
    keys.locked.store(true, Ordering::Release);
    confirm(&profile, &app);
    // A subsequent turn has already had a chance to report the first failure.
    eventually(|| keys.refused.load(Ordering::Acquire) >= 2);
    assert_eq!(
        app.task_view(tracked)
            .expect("vault locked")
            .status
            .discovery,
        Discovery::Failed(DiscoveryIssue::Keys)
    );
    // No authenticated protocol list yet. This is not evidence that
    // the torrent has no compatible source.
    assert_eq!(app.task_view(tracked).expect("locked").status.network, None);
    assert_eq!(DiscoveryIssue::Keys.action(), TaskAction::UnlockKeys);
    assert_eq!(TaskBlocker::Keys.action(), TaskAction::UnlockKeys);
    eventually(|| {
        app.task_view(plain).expect("plain route").status.activity == Activity::Transferring
    });
    assert!(!keys.queried.load(Ordering::Acquire));
    let control_version = app
        .task_view(tracked)
        .expect("blocked")
        .record
        .control_version;
    keys.locked.store(false, Ordering::Release);
    eventually(|| keys.queried.load(Ordering::Acquire));
    // The local resolver always refuses the endpoint. Unlocking the key
    // alone cannot turn that failed announcement into a successful one.
    eventually(|| {
        app.task_view(tracked)
            .expect("site rejected")
            .status
            .discovery
            == Discovery::Failed(DiscoveryIssue::Site)
    });
    let evaluated = app
        .task_view(tracked)
        .expect("visible")
        .status
        .network
        .expect("authenticated");
    assert_eq!(evaluated.denial(HttpTracker), None);
    assert_eq!(evaluated.denial(OutboundTcp), None);
    assert_eq!(DiscoveryIssue::Site.action(), TaskAction::Wait);
    assert_eq!(
        app.task_view(plain).expect("plain route").status.activity,
        Activity::Transferring
    );
    assert_eq!(
        app.task_view(tracked)
            .expect("resumed")
            .record
            .control_version,
        control_version
    );
    assert_eq!(
        profile.shutdown(Duration::from_secs(20)),
        Ok(ShutdownState::Clean)
    );

    // An unavailable provider must not fall back to a real system store.
    let missing = Arc::new(Keys::default());
    missing.locked.store(true, Ordering::Release);
    let reopened = ManagedProfile::open(options.keys(missing.clone())).expect("missing keys");
    let app = client(&reopened);
    confirm(&reopened, &app);
    eventually(|| {
        app.task_view(tracked)
            .expect("provider missing")
            .status
            .discovery
            == Discovery::Failed(DiscoveryIssue::Keys)
    });
    eventually(|| {
        app.task_view(plain).expect("plain route").status.activity == Activity::Transferring
    });
    assert!(missing.refused.load(Ordering::Acquire) > 0);
    assert!(missing.slots.lock().expect("slots").is_empty());
    assert_eq!(
        reopened.shutdown(Duration::from_secs(20)),
        Ok(ShutdownState::Clean)
    );
}

#[test]
fn changing_conditions_withdraw_and_restore_both_routes_without_editing_either_task() {
    let db = ManagedDir::new().expect("database");
    let root = ManagedDir::new().expect("root");
    let options = ProfileOptions::new(db.path().join("profile.db"), root.path());
    let profile = ManagedProfile::create(options).expect("create");
    let app = client(&profile);
    let tasks = [create(&app, false), create(&app, false)];
    let snapshots = tasks.map(|task_id| {
        eventually(|| running(&app.task_view(task_id).expect("initial task")));
        let execution =
            ito_contracts::managed::active_execution(&db.path().join("profile.db"), task_id);
        (app.task_view(task_id).expect("bound").record, execution)
    });
    let settings = NetworkSettings::new(
        [OutboundTcp, HttpTracker].into(),
        NetworkLimits::new(Some(16), Some(65_536), Some(8_192)).expect("budget"),
    )
    .expect("network");
    for switching in [false, true, false] {
        let conditions = ito_profile::NetworkConditions {
            switching,
            ..Default::default()
        };
        let applied = profile
            .configure_network(settings, conditions)
            .expect("change route");
        assert_eq!(applied.policy().conditions(), conditions);
        for (original, execution) in &snapshots {
            let task_id = original.task;
            let expected = if switching {
                Activity::Blocked(TaskBlocker::NetworkConditions)
            } else {
                Activity::Transferring
            };
            eventually(|| app.task_view(task_id).expect("route").status.activity == expected);
            let observed = app.task_view(task_id).expect("same task").record;
            assert_eq!(
                ito_contracts::managed::active_execution(&db.path().join("profile.db"), task_id),
                *execution
            );
            assert_eq!(observed.control_version, original.control_version);
            assert_eq!(observed.desired, Desired::Run);
        }
    }
    assert_eq!(
        profile.shutdown(Duration::from_secs(20)),
        Ok(ShutdownState::Clean)
    );
}
