//! An unanswered expansion may keep the old range, but a contradictory
//! observation or a proven fence must revoke it across inspection rounds.

use super::{
    driver::{Driver, observed, sample},
    *,
};
use ito_ports::network::{NetworkAction, NetworkPhase, NetworkSessionStore};
use ito_runtime::NetworkProgress::{Pending, Ready};

fn drift(action: &NetworkAction) -> NetworkInspection {
    let mut reply = observed(action);
    reply.listening = true;
    NetworkInspection::Observed(reply)
}

#[test]
fn an_inhibited_or_fenced_pending_expansion_never_exposes_its_previous_overlap_again() {
    for fenced in [false, true] {
        let db = Database::temporary();
        let host = db.create();
        let binding = bind(&host);
        let driver = Driver::new(&host);
        let network = host.network().with_drivers(&driver);
        let public = context(SourcePrivacy::Public);
        let open = configure(&host, tcp(4));
        driver::prepare_closed(&network, &open, binding, public);
        assert_eq!(sample(&network, &open, binding, public), Ok(Ready(tcp(4))));
        let wider = configure(&host, tcp(8));
        let step = || sample(&network, &wider, binding, public);
        if fenced {
            driver.respond(|action| NetworkInspection::Fenced(action.clone()));
            assert_eq!(step(), Ok(Pending(NetworkSettings::CLOSED)));
        } else {
            driver.respond(drift);
            assert_eq!(step(), Err(WorkerError::UnmatchedReply));
            assert_eq!(driver.inhibitions(), [binding]);
        }
        driver.respond(|_| NetworkInspection::Pending);
        assert_eq!(step(), Ok(Pending(NetworkSettings::CLOSED)));
        let status = host
            .store
            .network_status(host.history, binding)
            .expect("waiting");
        assert!(!status.settled);
        assert_eq!(status.published, Some(driver.actions()[1].sequence));
        let lost = status.latest.expect("withdrawn");
        assert_eq!(lost.overlap, NetworkSettings::CLOSED);
        assert_eq!(lost.phase, NetworkPhase::Unverified);
        assert_eq!(driver.actions().len(), 3);
        host.close();
    }
}
