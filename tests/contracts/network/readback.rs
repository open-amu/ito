//! The host must bind live physical evidence to the issued action. An
//! absent observation permits inspection only, never an implicit resend.

use super::{
    driver::{Driver, observed},
    *,
};
use ito_ports::network::{
    NetworkAction, NetworkConnections, NetworkPhase, NetworkSequence, NetworkSessionStore,
    NetworkStage,
};
use ito_runtime::NetworkProgress::{Pending, Ready};

const TASK: u32 = ito_domain::TaskLimits::DEFAULT_CONNECTIONS;

#[test]
fn lost_readbacks_consume_one_send_and_publication_requires_the_clamped_connection_limit() {
    let db = Database::temporary();
    let host = db.create();
    let binding = bind(&host);
    let totals = db.totals();
    let driver = Driver::new(&host);
    let worker = host.network().with_drivers(&driver);
    let requested = configure(&host, tcp(TASK + 1));
    let public = context(SourcePrivacy::Public);
    driver.respond(|_| NetworkInspection::Pending);
    for _ in 0..2 {
        assert_eq!(
            driver::sample(&worker, &requested, binding, public),
            Ok(Pending(NetworkSettings::CLOSED))
        );
    }
    let sent = driver.actions();
    assert_eq!(sent.len(), 1);
    let action = &sent[0];
    assert_eq!(action.policy.settings(), tcp(TASK + 1));
    assert_eq!(action.effective().settings(), tcp(TASK));
    assert_eq!(action.settings(), NetworkSettings::CLOSED);
    driver.respond(|action| NetworkInspection::Observed(observed(action)));
    assert_eq!(driver.inspections(), [action.clone(), action.clone()]);
    driver::prepare_closed(&worker, &requested, binding, public);
    driver.respond(|action| {
        driver::connected(
            action,
            NetworkConnections {
                tcp_out: TASK,
                ipv4: TASK,
                direct: TASK,
                ..Default::default()
            },
        )
    });
    assert_eq!(
        driver::sample(&worker, &requested, binding, public),
        Ok(Ready(tcp(TASK)))
    );
    assert_eq!(
        driver::sample(&worker, &requested, binding, public),
        Ok(Ready(tcp(TASK)))
    );
    assert_eq!(driver.actions().len(), 2);
    let activated = &driver.actions()[1];
    assert_eq!(activated.stage, NetworkStage::Activate(action.sequence));
    assert_eq!(activated.settings(), tcp(TASK));
    let inspections = driver.inspections();
    assert_eq!(inspections[..4], vec![action.clone(); 4]);
    assert_eq!(inspections[4..], vec![activated.clone(); 2]);
    let settled = host
        .store
        .network_status(host.history, binding)
        .expect("confirmed");
    assert!(settled.settled);
    assert_eq!(settled.published, Some(activated.sequence));
    assert_eq!(
        settled.latest.expect("record").phase,
        NetworkPhase::Confirmed
    );
    assert_eq!(db.totals(), totals);
    assert_eq!(host.scheduler.usage(), Ok(Capacity::default()));
    host.close();
}

#[test]
fn a_mismatched_readback_or_fence_can_neither_confirm_nor_replace_an_outstanding_send() {
    type Answer = fn(&NetworkAction) -> NetworkInspection;
    let incorrect: [Answer; 5] = [
        |action| {
            let mut reply = observed(action);
            reply.action.sequence = NetworkSequence::new(99).expect("different send");
            NetworkInspection::Observed(reply)
        },
        |action| {
            let mut reply = observed(action);
            reply.action.binding.id = BindingId::new(101).expect("different writer");
            NetworkInspection::Observed(reply)
        },
        |action| {
            let mut reply = observed(action);
            reply.actual = tcp(TASK + 1);
            NetworkInspection::Observed(reply)
        },
        |action| {
            // The eventual ceiling is still a violation during preparation.
            let mut reply = observed(action);
            reply.actual = tcp(TASK);
            NetworkInspection::Observed(reply)
        },
        |action| {
            let mut other = action.clone();
            other.sequence = NetworkSequence::new(99).expect("different send");
            NetworkInspection::Fenced(other)
        },
    ];
    for response in incorrect {
        let db = Database::temporary();
        let host = db.create();
        let binding = bind(&host);
        let requested = configure(&host, tcp(TASK + 1));
        let driver = Driver::new(&host);
        driver.respond(response);
        let worker = host.network().with_drivers(&driver);
        // Only a later inspection can replace a send on proof of a fence.
        for _ in 0..2 {
            assert_eq!(
                driver::sample(&worker, &requested, binding, context(SourcePrivacy::Public)),
                Err(WorkerError::UnmatchedReply)
            );
        }
        let sent = driver.actions();
        assert_eq!(sent.len(), 1);
        assert_eq!(driver.inspections(), vec![sent[0].clone(); 2]);
        assert_eq!(driver.inhibitions(), [binding; 2]);
        let pending = host
            .store
            .network_status(host.history, binding)
            .expect("not confirmed");
        assert!(!pending.settled);
        assert_eq!(pending.published, None);
        assert_eq!(pending.last_issued, Some(sent[0].sequence));
        assert_eq!(
            pending.latest.expect("pending").phase,
            NetworkPhase::Pending
        );
        assert_eq!(host.scheduler.usage(), Ok(Capacity::default()));
        host.close();
    }
}

#[test]
fn reporting_closed_settings_with_a_surviving_peer_does_not_complete_withdrawal() {
    let db = Database::temporary();
    let host = db.create();
    let binding = bind(&host);
    let driver = Driver::new(&host);
    let worker = host.network().with_drivers(&driver);
    let public = context(SourcePrivacy::Public);
    let open = configure(&host, tcp(8));
    driver::prepare_closed(&worker, &open, binding, public);
    assert_eq!(
        driver::sample(&worker, &open, binding, public),
        Ok(Ready(tcp(8)))
    );
    let closed = configure(&host, NetworkSettings::CLOSED);
    driver.respond(|action| {
        let mut reply = observed(action);
        reply.connections = NetworkConnections {
            tcp_out: 1,
            ipv4: 1,
            direct: 1,
            ..Default::default()
        };
        NetworkInspection::Observed(reply)
    });
    assert_eq!(
        driver::sample(&worker, &closed, binding, public),
        Err(WorkerError::UnmatchedReply)
    );
    let pending = host
        .store
        .network_status(host.history, binding)
        .expect("failed closure");
    assert!(!pending.settled);
    assert_eq!(pending.published, Some(driver.actions()[1].sequence));
    assert_eq!(
        pending.latest.expect("closure pending").phase,
        NetworkPhase::Pending
    );
    assert_eq!(driver.inhibitions(), [binding]);
    driver.respond(|action| NetworkInspection::Observed(observed(action)));
    assert_eq!(
        driver::sample(&worker, &closed, binding, public),
        Ok(Ready(NetworkSettings::CLOSED))
    );
    assert_eq!(driver.actions().len(), 3);
    assert_eq!(driver.inspections().len(), 5);
    host.close();
}
