//! Unknown outcomes and stale snapshots never trigger an implicit retry.

use super::*;
use crate::scheduler::Capacity;
use ito_ports::store::{ProfileId, StoreEpoch};
use std::cell::{Cell, RefCell};

#[derive(Clone, Copy)]
enum Fault {
    Before,
    After,
    Busy,
}

struct Store {
    policy: RefCell<NetworkPolicy>,
    fault: Fault,
    commits: Cell<usize>,
}

impl NetworkStore for Store {
    fn network_policy(&self, _: History) -> Result<NetworkPolicy, StoreFailure> {
        Ok(self.policy.borrow().clone())
    }
    fn network_ready(&self, _: History) -> Result<bool, StoreFailure> {
        Ok(false)
    }
    fn commit_network(&self, plan: &NetworkPlan) -> Result<(), StoreFailure> {
        self.commits.set(self.commits.get() + 1);
        assert!(plan.matches(history(), &self.policy.borrow()));
        match self.fault {
            Fault::Busy => return Err(StoreFailure::Busy),
            Fault::Before => {}
            Fault::After => {
                self.policy.replace(plan.next().clone());
            }
        }
        Err(StoreFailure::OutcomeUnknown)
    }
}

fn history() -> History {
    History {
        profile: ProfileId::new(7).expect("profile"),
        epoch: StoreEpoch::new(2).expect("history"),
    }
}

fn store(fault: Fault) -> Store {
    Store {
        policy: RefCell::new(NetworkPolicy::initial()),
        commits: Cell::new(0),
        fault,
    }
}

#[test]
fn the_host_can_distinguish_a_lost_reply_by_reading_the_policy_without_a_second_commit() {
    for fault in [Fault::Before, Fault::After, Fault::Busy] {
        let store = store(fault);
        let scheduler = Scheduler::default();
        let host = Network::new(&store, history(), &scheduler);
        let snapshot = host.policy().expect("initial");
        let conditions = NetworkConditions {
            metered: true,
            ..Default::default()
        };
        let expected = match fault {
            Fault::Before | Fault::After => StoreFailure::OutcomeUnknown,
            Fault::Busy => StoreFailure::Busy,
        };
        assert_eq!(
            host.configure(&snapshot, NetworkSettings::CLOSED, conditions),
            Err(expected.into())
        );
        let readback = host.policy().expect("read back");
        match fault {
            Fault::Before | Fault::Busy => assert_eq!(readback, snapshot),
            Fault::After => {
                assert_eq!(readback.policy().conditions(), conditions);
                assert_eq!(readback.policy().network_version().get(), 2);
                assert_eq!(
                    host.configure(&snapshot, NetworkSettings::CLOSED, Default::default()),
                    Err(StoreFailure::StalePlan.into())
                );
                assert_eq!(
                    host.configure(&readback, NetworkSettings::CLOSED, conditions),
                    Ok(readback.clone())
                );
            }
        }
        assert_eq!(store.commits.get(), 1);
        assert_eq!(scheduler.usage(), Ok(Capacity::default()));
        scheduler
            .seal_after::<WorkerError>(|| Ok(()))
            .expect("no active admission");
    }
}

#[test]
fn a_sealed_profile_rejects_a_network_edit_without_touching_storage() {
    let store = store(Fault::After);
    let scheduler = Scheduler::default();
    let host = Network::new(&store, history(), &scheduler);
    let old = host.policy().expect("initial");
    scheduler.seal().expect("stop");
    assert_eq!(
        host.configure(
            &old,
            NetworkSettings::CLOSED,
            NetworkConditions {
                switching: true,
                ..Default::default()
            }
        ),
        Err(StoreFailure::Closed.into())
    );
    assert_eq!(store.commits.get(), 0);
    assert_eq!(scheduler.usage(), Ok(Capacity::default()));
}

#[test]
fn ordinary_saturation_leaves_room_for_withdrawal_but_never_expansion() {
    use crate::scheduler::Limits;
    use ito_domain::{NetworkCapabilities, NetworkLimits};

    let settings = NetworkSettings::new(
        NetworkCapabilities::ALL,
        NetworkLimits::new(Some(8), Some(4096), Some(4096)).expect("rates"),
    )
    .expect("settings");
    let store = store(Fault::After);
    store.policy.replace(
        NetworkPolicy::initial()
            .configure(settings, Default::default())
            .expect("version available")
            .expect("open policy"),
    );
    let limits = Limits::new(
        Capacity {
            messages: 2,
            bytes: 2 << 20,
        },
        Capacity {
            messages: 1,
            bytes: 1 << 20,
        },
        1,
    )
    .expect("one ordinary slot");
    let scheduler = Scheduler::new(limits);
    let host = Network::new(&store, history(), &scheduler);
    let ordinary = scheduler.ordinary(1).expect("occupy ordinary slot");
    let open = host.policy().expect("read for withdrawal");
    assert_eq!(
        host.configure(&open, NetworkSettings::CLOSED, Default::default()),
        Err(StoreFailure::OutcomeUnknown.into()),
    );
    let closed = host.policy().expect("confirm withdrawal");
    assert_eq!(closed.policy().settings(), NetworkSettings::CLOSED);
    assert_eq!(
        host.configure(&closed, settings, Default::default()),
        Err(StoreFailure::Busy.into()),
    );
    assert_eq!(store.commits.get(), 1);
    drop(ordinary);
    assert_eq!(scheduler.usage(), Ok(Capacity::default()));
}
