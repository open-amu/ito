//! A missed send has two distinct outcomes. Absence permits another query.
//! A permanent driver fence permits one replacement carrying a new sequence.

use super::{driver::observed, *};
use ito_domain::Session;
use ito_ports::{
    network::{
        NetworkAction, NetworkDriver, NetworkInspection, NetworkPhase, NetworkSessionStore,
        NetworkStage,
    },
    session::DriverSession,
};
use ito_runtime::NetworkProgress::{Pending, Prepared, Ready, Restricted};
use std::cell::{Cell, RefCell};

#[derive(Clone, Copy)]
enum Probe {
    Unreachable,
    Drift,
    Fenced,
    Live,
}

struct FencedDriver {
    session: Session,
    probe: Cell<Probe>,
    sent: RefCell<Vec<NetworkAction>>,
    fences: Cell<usize>,
}

impl FencedDriver {
    fn new(host: &Host, initial: Probe) -> Self {
        Self {
            session: host.session,
            probe: Cell::new(initial),
            sent: RefCell::default(),
            fences: Cell::new(0),
        }
    }
}

impl DriverSession for FencedDriver {
    fn session(&self) -> Session {
        self.session
    }
}

impl NetworkDriver for FencedDriver {
    fn network_capabilities(&self) -> Option<ito_domain::NetworkCapabilities> {
        Some(ito_domain::NetworkCapabilities::ALL)
    }

    fn apply_network(&self, action: &NetworkAction) {
        let mut sent = self.sent.borrow_mut();
        if let Some(previous) = sent.last() {
            assert!(previous.sequence < action.sequence);
            assert_eq!(previous.binding, action.binding);
            match action.stage {
                NetworkStage::HistoricalPreparation(_) | NetworkStage::HistoricalActivation(..) => {
                    panic!("new historical send")
                }
                NetworkStage::Prepare(overlap) => {
                    assert_eq!(overlap, NetworkSettings::CLOSED);
                    assert!(matches!(self.probe.get(), Probe::Fenced));
                    self.probe.set(Probe::Live);
                }
                NetworkStage::Activate(prepared) => {
                    assert_eq!(prepared, previous.sequence);
                    assert!(matches!(self.probe.get(), Probe::Live));
                }
            }
        }
        sent.push(action.clone());
    }

    fn inspect_network(&self, action: &NetworkAction) -> NetworkInspection {
        assert_eq!(self.sent.borrow().last(), Some(action));
        match self.probe.get() {
            Probe::Unreachable => NetworkInspection::Pending,
            Probe::Drift => {
                let mut invalid = observed(action);
                invalid.listening = true;
                NetworkInspection::Observed(invalid)
            }
            Probe::Fenced => NetworkInspection::Fenced(action.clone()),
            Probe::Live => NetworkInspection::Observed(observed(action)),
        }
    }

    fn inhibit_network(&self, _: Binding) {
        self.fences.set(self.fences.get() + 1);
        self.probe.set(Probe::Fenced);
    }
}

#[test]
fn a_proven_fence_after_drift_replaces_the_invalidated_send_without_reusing_its_proof() {
    let db = Database::temporary();
    let host = db.create();
    let binding = bind(&host);
    let driver = FencedDriver::new(&host, Probe::Live);
    let worker = host.network().with_drivers(&driver);
    let public = context(SourcePrivacy::Public);
    let open = configure(&host, tcp(4));
    let step = || worker.drive(&worker.prepare(&open, binding).expect("sample"), public);
    assert_eq!(step(), Ok(Prepared(NetworkSettings::CLOSED)));
    assert_eq!(step(), Ok(Ready(tcp(4))));
    let original = driver.sent.borrow()[0].clone();
    driver.probe.set(Probe::Drift);
    assert_eq!(step(), Err(WorkerError::UnmatchedReply));
    assert_eq!(driver.fences.get(), 1);
    let failed = host
        .store
        .network_status(host.history, binding)
        .expect("lost proof");
    assert!(!failed.settled);
    assert_eq!(failed.published, Some(driver.sent.borrow()[1].sequence));
    assert_eq!(failed.published_settings(), NetworkSettings::CLOSED);
    assert_eq!(
        failed.latest.expect("assignment").phase,
        NetworkPhase::Unverified
    );
    assert_eq!(step(), Ok(Pending(NetworkSettings::CLOSED)));
    let status = host
        .store
        .network_status(host.history, binding)
        .expect("new issue");
    assert!(!status.settled);
    let second = status.latest.expect("replacement");
    assert_eq!(second.phase, NetworkPhase::Pending);
    assert_eq!(second.overlap, NetworkSettings::CLOSED);
    assert!(second.action.sequence > driver.sent.borrow()[1].sequence);
    assert_eq!(second.action.policy, original.policy);
    assert_eq!(step(), Ok(Prepared(NetworkSettings::CLOSED)));
    assert_eq!(step(), Ok(Ready(tcp(4))));
    assert_eq!(driver.sent.borrow().len(), 4);
    assert_eq!(
        host.store.network_origin(host.history, binding),
        Ok(Some(original))
    );
    assert_eq!(host.scheduler.usage(), Ok(Capacity::default()));
    host.close();
}

#[test]
fn a_missing_readback_never_authorizes_a_replacement_or_restores_a_cached_confirmation() {
    let db = Database::temporary();
    let host = db.create();
    let binding = bind(&host);
    let driver = FencedDriver::new(&host, Probe::Unreachable);
    let worker = host.network().with_drivers(&driver);
    let open = configure(&host, tcp(8));
    let step = || {
        worker.drive(
            &worker.prepare(&open, binding).expect("sample"),
            context(SourcePrivacy::Public),
        )
    };
    for _ in 0..3 {
        assert_eq!(step(), Ok(Pending(NetworkSettings::CLOSED)));
    }
    driver.probe.set(Probe::Live);
    assert_eq!(step(), Ok(Prepared(NetworkSettings::CLOSED)));
    assert_eq!(step(), Ok(Ready(tcp(8))));
    driver.probe.set(Probe::Unreachable);
    assert_eq!(step(), Ok(Pending(NetworkSettings::CLOSED)));
    assert_eq!(driver.sent.borrow().len(), 2);
    assert_eq!(driver.fences.get(), 0);
    host.close();
}

#[test]
fn a_missing_second_observation_blocks_the_other_binding_until_the_same_send_is_verified() {
    let db = Database::temporary();
    let host = db.create();
    let first = bind(&host);
    let second = bind_task(&host, 2, 11, 21, 8);
    let driver = driver::Driver::new(&host);
    let worker = host.network().with_drivers(&driver);
    let sample = |open: &NetworkSnapshot, binding| {
        worker.drive(
            &worker.prepare(open, binding).expect("sample"),
            context(SourcePrivacy::Public),
        )
    };
    let initial = configure(&host, tcp(4));
    driver::open_pair(&worker, &initial, first, second);
    let wider = configure(&host, tcp(8));
    assert_eq!(sample(&wider, first), Ok(Restricted(tcp(4))));
    driver.respond(|_| NetworkInspection::Pending);
    assert_eq!(sample(&wider, first), Ok(Pending(NetworkSettings::CLOSED)));
    driver.respond(|action| NetworkInspection::Observed(observed(action)));
    assert_eq!(sample(&wider, second), Ok(Restricted(tcp(4))));
    let stale = host
        .store
        .network_status(host.history, first)
        .expect("barrier");
    assert!(!stale.settled);
    assert_eq!(
        stale.latest.expect("assignment").phase,
        NetworkPhase::Unverified
    );
    assert_eq!(sample(&wider, first), Ok(Prepared(tcp(4))));
    assert_eq!(driver.actions().len(), 6);
    assert_eq!(sample(&wider, first), Ok(Ready(tcp(8))));
    assert_eq!(sample(&wider, second), Ok(Ready(tcp(8))));
    assert_eq!(driver.actions().len(), 8);
    host.close();
}
