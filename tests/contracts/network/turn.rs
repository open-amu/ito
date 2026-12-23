//! A binding turn covers inspection and its commit. No second worker may
//! apply or confirm a stale observation while that turn is outstanding.

use super::{
    driver::{Driver, observed, sample},
    *,
};
use ito_domain::Session;
use ito_ports::{
    network::{NetworkAction, NetworkDriver, NetworkSessionStore},
    session::DriverSession,
};
use ito_runtime::NetworkProgress::{Prepared, Ready};
use std::cell::Cell;

#[test]
fn competing_workers_with_the_same_target_obtain_exactly_one_send_right() {
    let db = Database::temporary();
    let host = db.create();
    let binding = bind(&host);
    let policy = configure(&host, tcp(8));
    for (progress, inspections) in [(Prepared(NetworkSettings::CLOSED), 1), (Ready(tcp(8)), 2)] {
        let target = host.network().prepare(&policy, binding).expect("sample");
        let start = Barrier::new(12);
        let run = || {
            let driver = Driver::new(&host);
            let network = host.network().with_drivers(&driver);
            start.wait();
            let result = network.drive(&target, context(SourcePrivacy::Public));
            assert!(driver.inhibitions().is_empty());
            if result == Ok(progress) {
                assert_eq!(driver.inspections().len(), inspections);
                assert_eq!(driver.inspections().last(), driver.actions().last());
                assert_eq!(driver.actions().len(), 1);
                return 1;
            }
            assert!(
                [
                    Err(StoreFailure::Busy.into()),
                    Err(StoreFailure::StalePlan.into())
                ]
                .contains(&result),
                "{result:?}"
            );
            assert!(driver.actions().is_empty());
            assert!(driver.inspections().is_empty());
            0
        };
        let winners: usize = thread::scope(|scope| {
            let handles: Vec<_> = (0..12).map(|_| scope.spawn(run)).collect();
            handles.into_iter().map(|h| h.join().expect("worker")).sum()
        });
        assert_eq!(winners, 1);
    }
    assert_eq!(host.scheduler.usage(), Ok(Capacity::default()));
    host.close();
}

struct DuringInspection<'a> {
    session: Session,
    inspect: &'a dyn Fn(),
    inhibited: Cell<Option<Binding>>,
}

impl DriverSession for DuringInspection<'_> {
    fn session(&self) -> Session {
        self.session
    }
}

impl NetworkDriver for DuringInspection<'_> {
    fn network_capabilities(&self) -> Option<ito_domain::NetworkCapabilities> {
        Some(ito_domain::NetworkCapabilities::ALL)
    }

    fn apply_network(&self, _: &NetworkAction) {
        panic!("the initial observation already consumed this send")
    }

    fn inspect_network(&self, action: &NetworkAction) -> NetworkInspection {
        (self.inspect)();
        NetworkInspection::Observed(observed(action))
    }

    fn inhibit_network(&self, binding: Binding) {
        assert!(self.inhibited.replace(Some(binding)).is_none());
    }
}

#[test]
fn an_inspection_excludes_a_second_observer_but_does_not_block_profile_withdrawal() {
    let db = Database::temporary();
    let host = db.create();
    let binding = bind(&host);
    let policy = configure(&host, tcp(4));
    let public = context(SourcePrivacy::Public);
    let initial = Driver::new(&host);
    let worker = host.network().with_drivers(&initial);
    driver::prepare_closed(&worker, &policy, binding, public);
    let inspect = || {
        assert_eq!(
            sample(&worker, &policy, binding, public),
            Err(StoreFailure::Busy.into())
        );
        assert_eq!(initial.inspections().len(), 1);
        configure(&host, NetworkSettings::CLOSED);
    };
    let driver = DuringInspection {
        session: host.session,
        inspect: &inspect,
        inhibited: Cell::new(None),
    };
    assert_eq!(
        sample(
            &host.network().with_drivers(&driver),
            &policy,
            binding,
            public
        ),
        Err(StoreFailure::StalePlan.into())
    );
    assert_eq!(driver.inhibited.get(), Some(binding));
    assert!(
        !host
            .store
            .network_status(host.history, binding)
            .expect("old barrier")
            .settled
    );
    assert_eq!(host.scheduler.usage(), Ok(Capacity::default()));
    host.close();
}
