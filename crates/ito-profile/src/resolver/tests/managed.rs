//! Run managed announcements with real grants and encrypted sources.
//! Both simulated DNS lookups stay inside the test process.

use super::*;
use crate::{
    Activity, AddOptions, Discovery, DiscoveryIssue, KeySlot, KeyStore, ManagedProfile,
    NetworkCapability::{HttpTracker, OutboundTcp},
    NetworkLimits, NetworkSettings, ProfileId, SecretKey, ShutdownState, SourceError, Torrent,
    fixture::{TORRENT, host_id, profile_with},
};
use std::collections::HashMap;

#[derive(Default)]
struct Keys(Mutex<HashMap<KeySlot, SecretKey>>);

impl KeyStore for Keys {
    fn load(&self, _: ProfileId, slot: KeySlot) -> Result<SecretKey, SourceError> {
        self.0
            .lock()
            .expect("keys")
            .get(&slot)
            .map(|key| SecretKey::new(*key.as_bytes()))
            .ok_or(SourceError::KeyUnavailable)
    }

    fn insert(&self, _: ProfileId, slot: KeySlot, key: &SecretKey) -> Result<(), SourceError> {
        let old = self
            .0
            .lock()
            .expect("keys")
            .insert(slot, SecretKey::new(*key.as_bytes()));
        assert!(old.is_none());
        Ok(())
    }
}

#[test]
fn a_stuck_system_lookup_never_holds_other_tasks_removal_shutdown_or_reopen() {
    let (lookups, requests) = controlled();
    let mut reopen = None;
    let (_sessions, _temp, profile, app) = profile_with(|mut options| {
        options.dns = lookups.clone();
        let options = options.keys(Arc::new(Keys::default()));
        reopen = Some(options.clone());
        options
    });
    let add = |name: &str| {
        let url = format!("http://{name}.invalid/announce");
        let mut bytes = format!("d8:announce{}:{url}", url.len()).into_bytes();
        bytes.extend_from_slice(&TORRENT[1..]);
        let torrent = Torrent::parse(&bytes).expect("tracker");
        app.add(host_id(), &torrent, AddOptions::default())
            .expect("task")
    };
    let stalled = add("stalled");
    let settings = NetworkSettings::new(
        [HttpTracker, OutboundTcp].into(),
        NetworkLimits::new(Some(16), Some(65536), Some(8192)).expect("budget"),
    )
    .expect("allow tracker");
    assert!(requests.try_recv().is_err());
    profile
        .configure_network(settings, Default::default())
        .expect("authorize");
    let (name, blocked) = requests
        .recv_timeout(Duration::from_secs(45))
        .expect("stalled");
    assert_eq!(name, "stalled.invalid.");
    let second = add("second");
    let (name, answer) = requests
        .recv_timeout(Duration::from_secs(45))
        .expect("second");
    assert_eq!(name, "second.invalid.");
    answer
        .send(Err(TrackerError::Unavailable))
        .expect("temporary failure");
    eventually(|| {
        let status = app.task_view(second.task).expect("other task").status;
        status.activity == Activity::Transferring
            && status.discovery == Discovery::Failed(DiscoveryIssue::Site)
    });
    assert_ne!(
        app.task_view(stalled.task)
            .expect("pending")
            .status
            .discovery,
        Discovery::Failed(DiscoveryIssue::Site)
    );
    app.remove(stalled.task, Some(stalled.control_version))
        .expect("remove");
    eventually(|| app.task(stalled.task).expect("retired").is_released());
    assert_eq!(
        profile.shutdown(Duration::from_secs(20)),
        Ok(ShutdownState::Clean)
    );
    let next = ManagedProfile::open(reopen.expect("input")).expect("reopen");
    let current = next.client(app.scope().principal).expect("authorize");
    blocked.send(Err(TrackerError::Unavailable)).expect("late");
    eventually(|| lookups.idle());
    assert!(current.task(stalled.task).expect("released").is_released());
    assert_eq!(
        current
            .task(second.task)
            .expect("survivor")
            .control_version(),
        second.control_version
    );
    assert!(requests.try_recv().is_err());
    assert_eq!(
        next.shutdown(Duration::from_secs(20)),
        Ok(ShutdownState::Clean)
    );
}
