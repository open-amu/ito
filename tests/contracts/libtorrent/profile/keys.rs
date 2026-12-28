//! A locked vault blocks discovery for its own tracker only. The cache
//! never supplies an address, including after the original key is unlocked.

#[cfg(target_os = "linux")]
#[path = "keys/trust.rs"]
mod trust;

use super::*;
use ito_domain::{
    NetworkCapability::{HttpTracker, OutboundTcp},
    NetworkLimits, NetworkSettings, TaskId,
};
use ito_ports::{
    network::TrackerError,
    sources::{SourceError, SourceKind},
    store::StoreFailure,
};
use ito_profile::{
    KeySlot, KeyStore, KeyVersion, ProfileError, ProfileId, Receipt, Resolver, SecretKey,
    TaskAction, TaskBlocker,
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
    refused: AtomicUsize,
    queried: AtomicBool,
}

impl KeyStore for Keys {
    fn load(&self, profile: ProfileId, slot: KeySlot) -> Result<SecretKey, SourceError> {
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

fn accept(mut operation: impl FnMut() -> Result<Receipt, ProfileError>) -> Receipt {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        match operation() {
            Err(ProfileError::Storage(StoreFailure::Busy)) if Instant::now() < deadline => {
                std::thread::yield_now();
            }
            result => return result.expect("admission"),
        }
    }
}

fn create(app: &ProfileClient, tracker: bool) -> TaskId {
    let (info, mut sources) = Metainfo::extract(&pieces::metadata()).expect("torrent");
    if tracker {
        sources
            .push(SourceKind::Tracker, 0, "http://tracker.invalid/announce")
            .expect("tracker");
    }
    let add = request(app);
    let created = accept(|| app.create(add, &info, &sources));
    let select = request(app);
    accept(|| app.select(select, created.task, created.control_version, &[file(2)]));
    created.task
}

#[test]
fn a_locked_tracker_reports_unlock_until_the_same_keys_are_available_again() {
    let db = ManagedDir::new().expect("database");
    let root = ManagedDir::new().expect("root");
    let keys = Arc::new(Keys::default());
    let options = ProfileOptions::new(db.path().join("profile.db"), root.path());
    let configured = options
        .clone()
        .keys(keys.clone(), KeyVersion::new(1).expect("key version"))
        .resolver(keys.clone());
    let mut profile = ManagedProfile::create(configured).expect("create");
    let app = client(&profile);
    let tracked = create(&app, true);
    let plain = create(&app, false);
    let network = NetworkSettings::new(
        [OutboundTcp, HttpTracker].into(),
        NetworkLimits::new(16, 65_536, 8_192).expect("rates"),
    )
    .expect("tracker only");
    let confirm = |profile: &mut ManagedProfile, app: &ProfileClient| {
        for task_id in [tracked, plain] {
            eventually(|| {
                app.task(task_id)
                    .expect("task")
                    .checkpoint_serial()
                    .is_some()
                    && app.blocker(task_id) == Ok(Some(TaskBlocker::NetworkConfirmation))
            });
        }
        profile
            .configure_network(network, Default::default())
            .expect("confirm");
    };
    keys.locked.store(true, Ordering::Release);
    confirm(&mut profile, &app);
    // A subsequent turn has already had a chance to report the first failure.
    eventually(|| keys.refused.load(Ordering::Acquire) >= 2);
    assert_eq!(app.blocker(tracked), Ok(Some(TaskBlocker::Keys)));
    assert_eq!(TaskBlocker::Keys.action(), TaskAction::UnlockKeys);
    eventually(|| app.blocker(plain) == Ok(None));
    assert!(!keys.queried.load(Ordering::Acquire));
    let control_version = app.task(tracked).expect("blocked").control_version();
    keys.locked.store(false, Ordering::Release);
    eventually(|| keys.queried.load(Ordering::Acquire));
    // The local resolver always refuses the endpoint. Unlocking the key
    // alone cannot turn that failed announcement into a successful one.
    eventually(|| app.blocker(tracked) == Ok(Some(TaskBlocker::Tracker)));
    assert_eq!(TaskBlocker::Tracker.action(), TaskAction::Wait);
    assert_eq!(app.blocker(plain), Ok(None));
    assert_eq!(
        app.task(tracked).expect("resumed").control_version(),
        control_version
    );
    assert_eq!(
        profile.close(Duration::from_secs(20)),
        Ok(ShutdownState::Clean)
    );

    let mut reopened = ManagedProfile::open(options).expect("no provider");
    let app = client(&reopened);
    confirm(&mut reopened, &app);
    eventually(|| app.blocker(tracked) == Ok(Some(TaskBlocker::Keys)));
    eventually(|| app.blocker(plain) == Ok(None));
    assert_eq!(
        reopened.close(Duration::from_secs(20)),
        Ok(ShutdownState::Clean)
    );
}

#[test]
fn changing_conditions_withdraw_and_restore_both_routes_without_editing_either_task() {
    let db = ManagedDir::new().expect("database");
    let root = ManagedDir::new().expect("root");
    let options = ProfileOptions::new(db.path().join("profile.db"), root.path());
    let mut profile = ManagedProfile::create(options).expect("create");
    let app = client(&profile);
    let tasks = [create(&app, false), create(&app, false)];
    let snapshots = tasks.map(|task_id| {
        eventually(|| {
            app.task(task_id)
                .expect("initial task")
                .checkpoint_serial()
                .is_some()
        });
        app.task(task_id).expect("bound")
    });
    let settings = NetworkSettings::new(
        [OutboundTcp, HttpTracker].into(),
        NetworkLimits::new(16, 65_536, 8_192).expect("budget"),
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
        for original in &snapshots {
            let task_id = original.execution().task;
            let expected = switching.then_some(TaskBlocker::NetworkConditions);
            eventually(|| app.blocker(task_id) == Ok(expected));
            let observed = app.task(task_id).expect("same task");
            assert_eq!(observed.execution(), original.execution());
            assert_eq!(observed.control_version(), original.control_version());
            assert_eq!(observed.desired(), Desired::Run);
        }
    }
    assert_eq!(
        profile.close(Duration::from_secs(20)),
        Ok(ShutdownState::Clean)
    );
}
