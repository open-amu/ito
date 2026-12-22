//! A local retry timer must survive a settled withdrawal without becoming
//! an opening grant or causing the group to consume new sequences.

use super::{
    driver::{Driver, sample},
    *,
};
use ito_ports::network::NetworkHold;
use ito_runtime::NetworkProgress::{Deferred, Pending, Prepared, Ready};
use std::time::Duration;

#[test]
fn a_cooldown_rearms_the_host_without_reissuing_the_same_closure() {
    let db = Database::temporary();
    let host = db.create();
    let binding = bind(&host);
    let driver = Driver::new(&host);
    let worker = host.network().with_drivers(&driver);
    let open = configure(&host, tcp(4));
    let public = context(SourcePrivacy::Public);
    let turn = || sample(&worker, &open, binding, public);
    let closed = NetworkSettings::CLOSED;

    for seconds in [30, 12, 1] {
        let remaining = Duration::from_secs(seconds);
        let hold = NetworkHold::Cooldown(remaining);
        driver.hold.set(Some(hold));
        assert_eq!(turn(), Ok(Deferred(hold)));
        assert_eq!(hold.retry_after(), Some(remaining));
        assert_eq!(Deferred(hold).settings(), closed);
        assert_eq!(driver.actions().len(), 1);
        assert_eq!(driver.actions()[0].settings(), closed);
    }

    // The timer only schedules reevaluation. Both barrier stages still apply.
    driver.hold.set(None);
    assert_eq!(turn(), Ok(Prepared(closed)));
    assert_eq!(turn(), Ok(Ready(tcp(4))));
    assert_eq!(driver.actions().len(), 3);

    driver.hold.set(Some(NetworkHold::Unavailable));
    driver.respond(|_| NetworkInspection::Pending);
    assert_eq!(turn(), Ok(Pending(closed)));
    driver.respond(|a| NetworkInspection::Observed(driver::observed(a)));
    assert_eq!(turn(), Ok(Deferred(NetworkHold::Unavailable)));
    let denied = configure(&host, closed);
    assert_eq!(sample(&worker, &denied, binding, public), Ok(Ready(closed)));
    assert_eq!(NetworkHold::Selection.retry_after(), None);
    assert_eq!(NetworkHold::Shutdown.retry_after(), None);
    for hold in [NetworkHold::Control, NetworkHold::Unavailable] {
        assert_eq!(hold.retry_after(), Some(Duration::from_secs(30)));
    }
}

#[test]
fn failed_listener_cleanup_disables_timers_but_cannot_prove_withdrawal() {
    let db = Database::temporary();
    let host = db.create();
    let binding = bind(&host);
    let driver = Driver::new(&host);
    let worker = host.network().with_drivers(&driver);
    let policy = configure(&host, tcp(4));
    let turn = || sample(&worker, &policy, binding, context(SourcePrivacy::Public));
    let hold = NetworkHold::ListenerCleanupFailed;
    driver.hold.set(Some(hold));
    assert_eq!(hold.retry_after(), None);

    driver.respond(|_| NetworkInspection::Pending);
    assert_eq!(turn(), Ok(Pending(NetworkSettings::CLOSED)));
    driver.respond(|a| NetworkInspection::Observed(driver::observed(a)));
    for _ in 0..2 {
        assert_eq!(turn(), Ok(Deferred(hold)));
    }
    assert_eq!(driver.actions().len(), 1);
    assert_eq!(driver.actions()[0].settings(), NetworkSettings::CLOSED);

    driver.respond(|_| NetworkInspection::Inconsistent);
    assert_eq!(turn(), Err(WorkerError::UnmatchedReply));
    assert_eq!(driver.inhibitions(), [binding]);
    assert_eq!(driver.actions().len(), 1);
}
