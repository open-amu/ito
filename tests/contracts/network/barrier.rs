//! One binding's proof cannot widen another's eligibility. Only confirmations
//! of the complete set of active participants can advance the shared barrier.

use super::{
    driver::{Driver, observed},
    *,
};
use ito_ports::network::{
    NetworkAction, NetworkPhase, NetworkSessionStore, NetworkStage, NetworkStatus,
};
use ito_runtime::NetworkProgress::{Pending, Prepared, Ready, Restricted};

fn status(host: &Host, binding: Binding) -> NetworkStatus {
    host.store
        .network_status(host.history, binding)
        .expect("read group")
}

fn origin(host: &Host, binding: Binding) -> NetworkAction {
    host.store
        .network_origin(host.history, binding)
        .expect("read origin")
        .expect("first action")
}

// Both bindings can widen a bare transport. A live source also consumes
// the aggregate rates, so its competing activations are covered in budget.rs.
#[test]
fn widening_waits_for_both_bindings_and_a_restriction_is_visible_before_either_acknowledges() {
    let db = Database::temporary();
    let host = db.create();
    let first = bind(&host);
    let second = bind_task(&host, 2, 11, 21, 8);
    let totals = db.totals();
    let driver = Driver::new(&host);
    let worker = host.network().with_drivers(&driver);
    let open = configure(&host, tcp(4));
    let public = context(SourcePrivacy::Public);
    assert_eq!(
        driver::sample(&worker, &open, first, public),
        Ok(Restricted(NetworkSettings::CLOSED))
    );
    assert_eq!(
        observed(&driver.actions()[0]).actual,
        NetworkSettings::CLOSED
    );
    driver::prepare_closed(&worker, &open, second, public);
    let first_origin = origin(&host, first);
    let second_origin = origin(&host, second);
    assert_eq!(
        driver.actions(),
        [first_origin.clone(), second_origin.clone()]
    );
    assert_eq!(status(&host, first).published, Some(second_origin.sequence));
    for (binding, prior) in [(first, &first_origin), (second, &second_origin)] {
        assert_eq!(prior.stage, NetworkStage::Prepare(NetworkSettings::CLOSED));
        assert_eq!(
            driver::sample(&worker, &open, binding, public),
            Ok(Ready(tcp(4)))
        );
        let sends = driver.actions();
        let full = sends.last().expect("activated");
        assert_eq!(full.stage, NetworkStage::Activate(prior.sequence));
        assert_eq!(full.settings(), tcp(4));
    }
    let published = status(&host, first).published;
    let wider = configure(&host, tcp(8));
    assert_eq!(
        driver::sample(&worker, &wider, first, public),
        Ok(Restricted(tcp(4)))
    );
    let partial = status(&host, first);
    assert!(!partial.settled);
    assert_eq!(partial.published, published);
    assert_eq!(driver.actions()[4].settings(), tcp(4));
    assert_eq!(
        partial.latest.expect("first proof").phase,
        NetworkPhase::Confirmed
    );

    driver.respond(|_| NetworkInspection::Pending);
    assert_eq!(
        driver::sample(&worker, &wider, second, public),
        Ok(Pending(tcp(4)))
    );
    let waiting = status(&host, second);
    assert!(!waiting.settled);
    assert_eq!(waiting.published, partial.published);
    let last = waiting.latest.expect("pending");
    assert_eq!(last.phase, NetworkPhase::Pending);
    assert_eq!(last.overlap, tcp(4));
    driver.respond(|action| NetworkInspection::Observed(observed(action)));
    assert_eq!(
        driver::sample(&worker, &wider, second, public),
        Ok(Prepared(tcp(4)))
    );
    assert_eq!(status(&host, second).published, Some(last.action.sequence));
    assert_eq!(driver.actions().len(), 6);
    for binding in [second, first] {
        assert_eq!(
            driver::sample(&worker, &wider, binding, public),
            Ok(Ready(tcp(8)))
        );
        let settled = status(&host, binding);
        assert!(settled.settled);
        assert!(settled.published > Some(last.action.sequence));
        assert_eq!(settled.last_issued, settled.published);
    }
    let published = status(&host, first).published;
    assert_eq!(driver.actions().len(), 8);

    let closed = configure(&host, NetworkSettings::CLOSED);
    driver.respond(|_| NetworkInspection::Pending);
    for binding in [first, second] {
        assert_eq!(
            driver::sample(&worker, &closed, binding, public),
            Ok(Pending(NetworkSettings::CLOSED))
        );
        assert_eq!(status(&host, binding).published, published);
        assert_eq!(
            driver.actions().last().expect("clamp").settings(),
            NetworkSettings::CLOSED
        );
    }
    assert_eq!(driver.actions().len(), 10);
    assert_eq!(origin(&host, first), first_origin);
    assert_eq!(origin(&host, second), second_origin);
    assert_eq!(db.totals(), totals);
    assert_eq!(host.scheduler.usage(), Ok(Capacity::default()));
    host.close();
}

#[test]
fn new_source_evidence_requires_a_new_sequence_even_when_the_host_policy_is_unchanged() {
    let db = Database::temporary();
    let host = db.create();
    let binding = bind(&host);
    let driver = Driver::new(&host);
    let worker = host.network().with_drivers(&driver);
    let open = configure(&host, settings(8));
    let public = context(SourcePrivacy::Public);
    let private = context(SourcePrivacy::Private);
    driver::prepare_closed(&worker, &open, binding, public);
    assert_eq!(
        driver::sample(&worker, &open, binding, public),
        Ok(Ready(settings(8)))
    );
    let original = origin(&host, binding);

    driver.respond(|_| NetworkInspection::Pending);
    let direct = tcp(8);
    assert_eq!(
        driver::sample(&worker, &open, binding, private),
        Ok(Pending(direct))
    );
    let current = status(&host, binding);
    assert!(!current.settled);
    assert_eq!(current.published, Some(driver.actions()[1].sequence));
    let latest = current.latest.expect("new evidence").action;
    assert_eq!(latest.policy, original.policy);
    assert!(latest.sequence > original.sequence);
    assert_eq!(latest.context, private);
    for feature in [Dht, Pex] {
        assert_eq!(
            latest.effective().denial(feature),
            Some(NetworkDenial::Privacy)
        );
    }

    driver.respond(|action| NetworkInspection::Observed(observed(action)));
    assert_eq!(
        driver::sample(&worker, &open, binding, private),
        Ok(Ready(direct))
    );
    for privacy in [
        SourcePrivacy::Public,
        SourcePrivacy::DeclaredPublic,
        SourcePrivacy::Unknown,
    ] {
        assert_eq!(
            driver::sample(&worker, &open, binding, context(privacy)),
            Err(WorkerError::Planning(ito_engine::PlanError::Domain(
                ito_domain::DomainError::StaleExecution
            )))
        );
    }
    let actions = driver.actions();
    assert_eq!(actions.len(), 3);
    assert_eq!(actions[0], original);
    assert_eq!(actions[2], latest);
    assert_eq!(origin(&host, binding), original);
    assert_eq!(host.network().policy(), Ok(open));
    host.close();
}

#[test]
fn interrupted_widening_never_becomes_the_floor_for_a_later_version() {
    let db = Database::temporary();
    let host = db.create();
    let first = bind(&host);
    let second = bind_task(&host, 2, 11, 21, 8);
    let driver = Driver::new(&host);
    let worker = host.network().with_drivers(&driver);
    let public = context(SourcePrivacy::Public);
    let baseline = configure(&host, tcp(4));
    driver::open_pair(&worker, &baseline, first, second);
    let published = status(&host, first).published;
    let wider = configure(&host, tcp(8));
    assert_eq!(
        driver::sample(&worker, &wider, first, public),
        Ok(Restricted(tcp(4)))
    );
    let newest = configure(&host, tcp(12));
    // Eight was requested but no writer was allowed to install it.
    assert_eq!(
        driver::sample(&worker, &newest, first, public),
        Ok(Restricted(tcp(4)))
    );
    driver.respond(|_| NetworkInspection::Pending);
    // The second skipped a version. It cannot prove that no revocation intervened.
    assert_eq!(
        driver::sample(&worker, &newest, second, public),
        Ok(Pending(NetworkSettings::CLOSED))
    );
    assert_eq!(status(&host, second).published, published);
    driver.respond(|action| NetworkInspection::Observed(observed(action)));
    assert_eq!(driver.actions()[4].settings(), tcp(4));
    assert_eq!(driver.actions()[5].settings(), tcp(4));
    assert_eq!(driver.actions()[6].settings(), NetworkSettings::CLOSED);
    driver::prepare_closed(&worker, &newest, second, public);
    assert_eq!(
        driver::sample(&worker, &newest, second, public),
        Ok(Ready(tcp(12)))
    );
    assert_eq!(
        driver::sample(&worker, &newest, first, public),
        Ok(Ready(tcp(12)))
    );
    assert_eq!(driver.actions().len(), 9);
    host.close();
}
