//! Ordinary restart keeps the send ledger, but each live writer has to
//! prove its physical state again before a peer can expand the profile.

use super::{
    driver::{Driver, sample},
    *,
};
use ito_ports::network::{NetworkPhase, NetworkSessionStore, NetworkStage, OtherBindings};
use ito_runtime::NetworkProgress::{Ready, Restricted};

#[test]
fn a_reopened_preparation_must_wait_for_its_peers_to_be_inspected_again() {
    let db = Database::temporary();
    let host = db.create();
    let first = bind(&host);
    let second = bind_task(&host, 2, 11, 21, 8);
    let driver = Driver::new(&host);
    let worker = host.network().with_drivers(&driver);
    let public = context(SourcePrivacy::Public);
    let policy = configure(&host, tcp(8));
    assert_eq!(
        sample(&worker, &policy, first, public),
        Ok(Restricted(NetworkSettings::CLOSED))
    );
    driver::prepare_closed(&worker, &policy, second, public);
    let old = driver.actions();
    host.close();

    let host = db.reopen();
    let policy = host.network().policy().expect("same policy");
    let driver = Driver::new(&host);
    let worker = host.network().with_drivers(&driver);
    for binding in [first, second] {
        let before = host
            .store
            .network_status(host.history, binding)
            .expect("after restart");
        assert_eq!(before.other_bindings, OtherBindings::Unverified);
    }
    let step = |binding| sample(&worker, &policy, binding, public);
    assert_eq!(step(first), Ok(Restricted(NetworkSettings::CLOSED)));
    assert!(driver.actions().is_empty());
    let stale = host
        .store
        .network_status(host.history, second)
        .expect("other writer");
    assert!(!stale.settled);
    assert_eq!(stale.other_bindings, OtherBindings::Confirmed);
    assert_eq!(stale.last_issued, Some(old[1].sequence));
    let unverified = stale.latest.expect("preserved assignment");
    assert_eq!(unverified.phase, NetworkPhase::Unverified);
    assert_eq!(unverified.action, old[1]);
    driver::prepare_closed(&worker, &policy, second, public);
    assert_eq!(driver.inspections(), old);
    assert!(driver.actions().is_empty());
    assert_eq!(step(first), Ok(Ready(tcp(8))));
    assert_eq!(step(second), Ok(Ready(tcp(8))));
    let actions = driver.actions();
    assert_eq!(actions.len(), 2);
    for (send, prepared) in actions.iter().zip(old) {
        assert_eq!(send.stage, NetworkStage::Activate(prepared.sequence));
    }
    host.close();
}

#[test]
fn an_uninspected_old_policy_cannot_supply_an_overlap_after_restart() {
    let db = Database::temporary();
    let host = db.create();
    let first = bind(&host);
    let second = bind_task(&host, 2, 11, 21, 8);
    let driver = Driver::new(&host);
    let worker = host.network().with_drivers(&driver);
    let public = context(SourcePrivacy::Public);
    let initial = configure(&host, tcp(4));
    driver::open_pair(&worker, &initial, first, second);
    configure(&host, tcp(8));
    host.close();

    let host = db.reopen();
    let policy = host.network().policy().expect("wider policy");
    let driver = Driver::new(&host);
    let worker = host.network().with_drivers(&driver);
    assert_eq!(
        sample(&worker, &policy, first, public),
        Ok(Restricted(NetworkSettings::CLOSED))
    );
    assert_eq!(
        driver.actions()[0].stage,
        NetworkStage::Prepare(NetworkSettings::CLOSED)
    );
    driver::prepare_closed(&worker, &policy, second, public);
    assert_eq!(sample(&worker, &policy, first, public), Ok(Ready(tcp(8))));
    host.close();
}

#[test]
fn an_unanswered_preparation_loses_its_overlap_but_remains_inspectable_after_restart() {
    use ito_runtime::NetworkProgress::{Pending, Prepared};

    let db = Database::temporary();
    let host = db.create();
    let binding = bind(&host);
    let driver = Driver::new(&host);
    let worker = host.network().with_drivers(&driver);
    let public = context(SourcePrivacy::Public);
    let initial = configure(&host, tcp(4));
    driver::prepare_closed(&worker, &initial, binding, public);
    assert_eq!(
        sample(&worker, &initial, binding, public),
        Ok(Ready(tcp(4)))
    );
    let wider = configure(&host, tcp(8));
    driver.respond(|_| NetworkInspection::Pending);
    assert_eq!(
        sample(&worker, &wider, binding, public),
        Ok(Pending(tcp(4)))
    );
    let sent = driver.actions()[2].clone();
    assert_eq!(sent.stage, NetworkStage::Prepare(tcp(4)));
    host.close();

    let host = db.reopen();
    let policy = host.network().policy().expect("wider policy");
    let driver = Driver::new(&host);
    let worker = host.network().with_drivers(&driver);
    let step = || sample(&worker, &policy, binding, public);
    driver.respond(|_| NetworkInspection::Pending);
    assert_eq!(step(), Ok(Pending(NetworkSettings::CLOSED)));
    let latest = host
        .store
        .network_status(host.history, binding)
        .expect("reopened")
        .latest
        .expect("same send");
    assert_eq!(latest.phase, NetworkPhase::Unverified);
    assert_eq!(latest.overlap, NetworkSettings::CLOSED);
    assert_eq!(latest.action, sent);
    driver.respond(|action| NetworkInspection::Observed(driver::observed(action)));
    assert_eq!(step(), Ok(Prepared(tcp(4))));
    assert!(driver.actions().is_empty());
    assert_eq!(step(), Ok(Ready(tcp(8))));
    assert_eq!(
        driver.actions()[0].stage,
        NetworkStage::Activate(sent.sequence)
    );
    host.close();
}
