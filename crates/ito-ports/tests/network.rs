//! Profile authority covers the complete predecessor and the storage epoch.

use ito_domain::{NetworkConditions, NetworkPolicy, NetworkSettings};
use ito_ports::{
    network::NetworkPlan,
    store::{History, ProfileId, StoreEpoch},
};

fn history(profile: u64, store_epoch: u64) -> History {
    History {
        profile: ProfileId::new(profile).expect("profile"),
        epoch: StoreEpoch::new(store_epoch).expect("history"),
    }
}

#[test]
fn a_policy_plan_cannot_cross_a_restore_or_another_profile_with_the_same_counter() {
    let original = history(1, 1);
    let start = NetworkPolicy::initial();
    let pause = NetworkConditions {
        paused: true,
        ..Default::default()
    };
    let plan = NetworkPlan::configure(original, &start, NetworkSettings::CLOSED, pause)
        .expect("valid edit")
        .expect("changed");
    assert_eq!(plan.history(), original);
    assert_eq!(plan.expected(), Some(&start));
    assert!(plan.matches(original, &start));
    assert!(!plan.matches(history(2, 1), &start));
    assert!(!plan.matches(history(1, 2), &start));
    assert!(!plan.matches(original, plan.next()));
    assert_eq!(plan.next().conditions(), pause);
    assert_eq!(plan.next().network_version().get(), 2);
    assert_eq!(
        NetworkPlan::configure(original, plan.next(), NetworkSettings::CLOSED, pause),
        Ok(None)
    );
}

#[test]
fn equal_policy_versions_do_not_hide_different_environmental_restrictions() {
    let start = NetworkPolicy::initial();
    let closed = NetworkSettings::CLOSED;
    let restricted = |conditions| {
        start
            .configure(closed, conditions)
            .expect("valid")
            .expect("changed")
    };
    let metered = restricted(NetworkConditions {
        metered: true,
        ..Default::default()
    });
    let power = restricted(NetworkConditions {
        low_battery: true,
        ..Default::default()
    });
    assert_eq!(power.network_version(), metered.network_version());
    let original = history(1, 1);
    let lift = NetworkPlan::configure(original, &metered, closed, NetworkConditions::default())
        .expect("valid edit")
        .expect("changed");
    assert!(lift.matches(original, &metered));
    assert!(!lift.matches(original, &power));
}
