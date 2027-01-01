//! Exercise profile policy transactions independently of user command acceptance.

mod commit;
mod encoding;
mod history;
mod interruption;
pub(super) mod validation;

use crate::OpenMode;
use ito_domain::{
    NetworkCapabilities, NetworkConditions, NetworkLimits, NetworkPolicy, NetworkSettings,
};
use ito_ports::{
    clock::Clock,
    network::NetworkPlan,
    store::{History, ProfileId, StoreEpoch},
};

pub(super) struct FixedClock;
impl Clock for FixedClock {
    fn now(&self) -> u64 {
        125
    }
}

pub(super) fn original() -> History {
    History {
        profile: ProfileId::new(7).expect("profile"),
        epoch: StoreEpoch::new(11).expect("epoch"),
    }
}

pub(super) fn create() -> OpenMode {
    OpenMode::Create {
        profile: original().profile,
        epoch: original().epoch,
    }
}

pub(super) fn existing(history: History) -> OpenMode {
    OpenMode::Existing {
        profile: history.profile,
        epoch: history.epoch,
    }
}

fn settings() -> NetworkSettings {
    let limits =
        NetworkLimits::new(Some(1), Some(i32::MAX as u32), Some(123)).expect("finite limits");
    NetworkSettings::new(NetworkCapabilities::ALL, limits).expect("explicit settings")
}

fn configure(
    history: History,
    current: &NetworkPolicy,
    settings: NetworkSettings,
    conditions: NetworkConditions,
) -> NetworkPlan {
    NetworkPlan::configure(history, current, settings, conditions)
        .expect("valid change")
        .expect("distinct policy")
}

fn first(history: History) -> NetworkPlan {
    configure(
        history,
        &NetworkPolicy::initial(),
        settings(),
        NetworkConditions::default(),
    )
}
