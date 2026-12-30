//! A second confirmation must observe the first commit and cannot publish
//! its policy ahead of the previous caller.

use super::*;
use crate::{
    NetworkCapability, NetworkLimits, ShutdownState,
    fixture::{eventually, profile},
};
use std::{
    sync::{Barrier, TryLockError},
    thread,
    time::Duration,
};

#[test]
fn concurrent_confirmations_keep_the_profile_open_and_publish_the_last_policy() {
    let (_sessions, _temp, host, _app) = profile();
    let shared = &host.shared;
    let network = Network::new(&*shared.store, shared.store.history(), &shared.scheduler);
    let settings = NetworkSettings::new(
        [NetworkCapability::OutboundTcp].into(),
        NetworkLimits::new(16, 65_536, 8_192).expect("budget"),
    )
    .expect("transport");
    let start = Barrier::new(2);
    let confirm = |paused| {
        start.wait();
        let conditions = NetworkConditions {
            paused,
            ..Default::default()
        };
        let snapshot = host
            .configure_network(settings, conditions)
            .expect("confirm");
        assert_eq!(snapshot.policy().settings(), settings);
        assert_eq!(snapshot.policy().conditions(), conditions);
        snapshot
    };
    let mut results = thread::scope(|scope| {
        // Pause publication. An independent reader can see the new policy
        // while the first caller still has to exclude the next confirmation.
        let cache = shared.network.lock().expect("hold publication");
        let open = scope.spawn(|| confirm(false));
        let paused = scope.spawn(|| confirm(true));
        let observed = scope
            .spawn(|| {
                eventually(|| network.policy().expect("durable").policy().settings() == settings)
            })
            .join();
        let serialized = matches!(host.configuration.try_lock(), Err(TryLockError::WouldBlock));
        drop(cache);
        observed.expect("committed before publication");
        assert!(
            serialized,
            "configuration must exclude a second writer until publication"
        );
        [open.join().expect("open"), paused.join().expect("pause")]
    });
    results.sort_by_key(|snapshot| snapshot.policy().network_version());
    assert_eq!(results[0].policy().network_version().get(), 2);
    assert_eq!(results[1].policy().network_version().get(), 3);
    assert_eq!(network.policy().expect("latest"), results[1]);
    assert_eq!(
        shared.network.lock().expect("published").as_ref(),
        Some(&results[1])
    );
    shared.ensure_open().expect("still running");
    assert_eq!(
        host.shutdown(Duration::from_secs(15)),
        Ok(ShutdownState::Clean)
    );
}
