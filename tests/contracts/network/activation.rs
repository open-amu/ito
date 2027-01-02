//! Preparation can lose authority between turns. Every expansion requires
//! another matching inspection before a new physical send is allowed.

use super::{
    driver::{Driver, observed, sample},
    *,
};
use ito_domain::NetworkCapability::{Listen, PortMapping};
use ito_ports::network::{NetworkPhase, NetworkSessionStore, NetworkStage};
use ito_runtime::NetworkProgress::{Pending, Ready, Restricted};

#[test]
fn a_driver_that_opened_before_activation_loses_its_preparation() {
    let db = Database::temporary();
    let host = db.create();
    let binding = bind(&host);
    let driver = Driver::new(&host);
    let worker = host.network().with_drivers(&driver);
    let public = context(SourcePrivacy::Public);
    let ceiling = requested([Listen, PortMapping, Dht].into(), 4);
    let policy = configure(&host, ceiling);
    driver::prepare_closed(&worker, &policy, binding, public);
    let preparation = driver.actions()[0].clone();
    assert_eq!(preparation.effective().settings(), ceiling);
    assert_eq!(preparation.settings(), NetworkSettings::CLOSED);

    driver.respond(|action| {
        let mut reply = observed(action);
        reply.actual = action.effective().settings();
        reply.listening = true;
        reply.port_mapping = true;
        reply.dht_authorized = true;
        NetworkInspection::Observed(reply)
    });
    assert_eq!(
        sample(&worker, &policy, binding, public),
        Err(WorkerError::UnmatchedReply)
    );
    assert_eq!(driver.inhibitions(), [binding]);
    assert_eq!(driver.actions(), std::slice::from_ref(&preparation));
    let status = host
        .store
        .network_status(host.history, binding)
        .expect("revoked");
    assert!(!status.settled);
    assert_eq!(
        status.latest.expect("invalid proof").phase,
        NetworkPhase::Unverified
    );
    driver.respond(|action| NetworkInspection::Observed(observed(action)));
    driver::prepare_closed(&worker, &policy, binding, public);
    assert_eq!(driver.actions().len(), 1);
    assert_eq!(
        sample(&worker, &policy, binding, public),
        Ok(Ready(ceiling))
    );
    assert_eq!(
        driver.actions()[1].stage,
        NetworkStage::Activate(preparation.sequence)
    );
    host.close();
}

#[test]
fn an_unobserved_activation_holds_back_the_next_writer_without_resending() {
    let db = Database::temporary();
    let host = db.create();
    let first = bind(&host);
    let second = bind_task(&host, 2, 11, 21, 8);
    let driver = Driver::new(&host);
    let worker = host.network().with_drivers(&driver);
    let public = context(SourcePrivacy::Public);
    let open = configure(&host, tcp(8));
    let step = |binding| sample(&worker, &open, binding, public);
    assert_eq!(step(first), Ok(Restricted(NetworkSettings::CLOSED)));
    driver::prepare_closed(&worker, &open, second, public);
    driver.respond(|action| match action.stage {
        NetworkStage::HistoricalPreparation(_) | NetworkStage::HistoricalActivation(..) => {
            panic!("new historical send")
        }
        NetworkStage::Prepare(_) => NetworkInspection::Observed(observed(action)),
        NetworkStage::Activate(_) => NetworkInspection::Pending,
    });
    for _ in 0..2 {
        assert_eq!(step(first), Ok(Pending(NetworkSettings::CLOSED)));
        assert_eq!(step(second), Ok(Restricted(NetworkSettings::CLOSED)));
        assert_eq!(driver.actions().len(), 3);
        assert_eq!(driver.actions()[1].settings(), NetworkSettings::CLOSED);
        assert_eq!(driver.actions()[2].settings(), tcp(8));
    }
    driver.respond(|action| NetworkInspection::Observed(observed(action)));
    assert_eq!(step(first), Ok(Ready(tcp(8))));
    assert_eq!(driver.actions().len(), 3);
    assert_eq!(step(second), Ok(Ready(tcp(8))));
    assert_eq!(driver.actions().len(), 4);
    host.close();
}

#[test]
fn an_inconsistent_native_measurement_withdraws_the_entire_pending_overlap() {
    let db = Database::temporary();
    let host = db.create();
    let binding = bind(&host);
    let driver = Driver::new(&host);
    let worker = host.network().with_drivers(&driver);
    let public = context(SourcePrivacy::Public);
    let first = configure(&host, tcp(8));
    driver::prepare_closed(&worker, &first, binding, public);
    assert_eq!(sample(&worker, &first, binding, public), Ok(Ready(tcp(8))));
    let reduced = configure(&host, tcp(4));
    driver.respond(|_| NetworkInspection::Pending);
    assert_eq!(
        sample(&worker, &reduced, binding, public),
        Ok(Pending(tcp(4)))
    );
    driver.respond(|_| NetworkInspection::Inconsistent);
    assert_eq!(
        sample(&worker, &reduced, binding, public),
        Err(WorkerError::UnmatchedReply)
    );
    let status = host
        .store
        .network_status(host.history, binding)
        .expect("revoked");
    assert_eq!(status.published_settings(), NetworkSettings::CLOSED);
    assert_eq!(
        status.latest.expect("proof").phase,
        NetworkPhase::Unverified
    );
    assert_eq!(driver.inhibitions(), [binding]);
    assert_eq!(driver.actions().len(), 3);
    host.close();
}
