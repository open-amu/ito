//! Stop immediately after the policy transaction, before any clean shutdown.

use ito_contracts::Host;
use ito_domain::{
    NetworkCapability::OutboundTcp, NetworkConditions, NetworkLimits, NetworkSettings,
};
use std::{io, path::Path};

pub(super) fn run(path: &Path) {
    let host = Host::attach(path);
    let worker = host.network();
    let initial = worker.policy().expect("load profile");
    let settings = NetworkSettings::new(
        [OutboundTcp].into(),
        NetworkLimits::new(8, 65536, 8192).expect("limits"),
    )
    .expect("settings");
    let restricted = NetworkConditions {
        metered: true,
        ..Default::default()
    };
    let policy = worker
        .configure(&initial, settings, restricted)
        .expect("commit");
    super::send(&policy.policy().network_version().get().to_string());
    assert!(io::stdin().lines().next().is_none());
}
