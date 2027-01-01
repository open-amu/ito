//! A refused group can open and release every partial pin between two
//! reviews. Keep its demand long enough to fund another attempt.

use super::{Child, exhaust, isolated};
use crate::{
    FileId, NetworkCapability, NetworkLimits, NetworkSettings, ShutdownState,
    fixture::{eventually, profile},
};
use ito_ports::files::{FileKind, FileRoot, PayloadRoot, Target};
use ito_ports::store::StoreFailure;
use std::time::Duration;

#[test]
fn a_refused_group_still_counts_when_the_coordinator_missed_the_attempt() {
    isolated(
        "pressure::a_refused_group_still_counts_when_the_coordinator_missed_the_attempt",
        Child::Current,
        exercise,
    );
}

fn exercise() {
    let (_sessions, _temp, host, app) = profile();
    let settings = NetworkSettings::new(
        [NetworkCapability::OutboundTcp].into(),
        NetworkLimits::default(),
    )
    .expect("peer route");
    let confirm = || {
        host.configure_network(settings, Default::default())
            .expect("confirm")
            .policy()
            .settings()
            .limits()
            .expect("open")
    };
    let original = confirm();
    let roots = app.shared.roots().expect("output");
    let root = &roots.select(None).expect("default").root;
    let base = root
        .prepare(&[Target {
            path: "boundary".into(),
            kind: FileKind::Boundary,
        }])
        .expect("test group");
    let ids: Vec<_> = (1..=32)
        .map(|id| FileId::new(id).expect("member"))
        .collect();
    let group = root.prepare_payloads(&base, &ids, None).expect("files");
    let old = root.pin_payloads(&base, &group[..8]).expect("old group");
    assert_eq!(confirm(), original);
    let block = || {
        app.shared
            .call(|| app.shared.configuring())
            .expect("hold off review")
    };
    let blocked = block();
    let mut held = exhaust();
    held.truncate(held.len() - 20);
    assert!(matches!(
        root.pin_payloads(&base, &group),
        Err(StoreFailure::Busy)
    ));
    drop(held);
    assert_eq!(root.pinned_payloads(), 8);
    drop(blocked);
    let reduced = confirm();
    assert!(
        reduced.connections() < original.connections(),
        "{reduced:?} vs {original:?}"
    );
    assert_eq!(
        reduced.requested_connections(),
        original.requested_connections()
    );
    drop(root.pin_payloads(&base, &group).expect("retry"));
    let current = || {
        host.network_policy()
            .expect("readback")
            .policy()
            .settings()
            .limits()
    };
    eventually(|| current() == Some(original));

    // The next failure is on the reader path. Do not issue another
    // confirmation. The coordinator must retain the peak until publication.
    let blocked = block();
    let mut held = exhaust();
    held.truncate(held.len() - 20);
    assert!(matches!(
        root.read_group(&base, &group),
        Err(StoreFailure::Busy)
    ));
    drop(held);
    assert_eq!(root.pinned_payloads(), 8);
    drop(blocked);
    eventually(|| current() == Some(reduced));
    drop(root.read_group(&base, &group).expect("reader retry"));
    drop(old);
    eventually(|| current() == Some(original));
    drop(roots);
    assert_eq!(
        host.shutdown(Duration::from_secs(15)),
        Ok(ShutdownState::Clean)
    );
}
