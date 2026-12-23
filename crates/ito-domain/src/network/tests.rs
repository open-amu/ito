//! Recreate the profile and a single execution independently. A requested
//! feature must pass its own gates before the host may attempt to use it.

mod eligibility;
mod intersection;
mod origin;
mod profile;

use super::*;

fn settings(features: NetworkCapabilities) -> NetworkSettings {
    let limits = NetworkLimits::new(8, 1000, 500).expect("finite limits");
    NetworkSettings::new(features, limits).unwrap_or(NetworkSettings::CLOSED)
}

fn policy(features: NetworkCapabilities) -> NetworkPolicy {
    let initial = NetworkPolicy::initial();
    initial
        .configure(settings(features), NetworkConditions::default())
        .expect("first transition")
        .unwrap_or(initial)
}

fn context() -> NetworkContext {
    NetworkContext {
        build: NetworkCapabilities::ALL,
        driver: NetworkCapabilities::ALL,
        probe: NetworkCapabilities::ALL,
        source: NetworkCapabilities::ALL,
        user: NetworkCapabilities::ALL,
        privacy: SourcePrivacy::Public,
        output_authorized: true,
    }
}
