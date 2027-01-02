//! A budget reservation cannot authorize a new intent after shutdown seals.

use super::*;
use ito_runtime::ServiceError;

#[test]
fn a_queued_pause_cannot_cross_the_shutdown_seal_or_strand_the_writer() {
    let t = installed();
    let h = &t.host;
    let before = t.snapshot();
    let request = t
        .client
        .pause(3, before.execution().task, before.control_version());
    let queued = h
        .service
        .enqueue(request.clone())
        .expect("reserve before shutdown");
    let sessions = Sessions::new(&t, None);
    let mut close = h
        .managed_shutdown(&sessions, &t.root, &[t.binding])
        .expect("coordinator");
    assert_eq!(close.close(Duration::ZERO), Ok(ShutdownState::TimedOut));
    let reply = queued.run();
    assert_eq!(
        reply.result(),
        Err(ServiceError::Storage(StoreFailure::Closed))
    );
    assert_eq!(h.scheduler.usage().expect("handoff").messages, 1);
    assert!(!marker(&t).0);
    drop(reply);
    assert_eq!(close.close(WAIT), Ok(ShutdownState::Clean));
    let next = t.db.reopen();
    let after = next.snapshot(t.client.scope, before.execution().task);
    assert_eq!(after.desired(), Desired::Run);
    assert_eq!(after.control_version(), before.control_version());
    assert_eq!(after.checkpoint_serial().expect("final sample").get(), 1);
    assert_eq!(
        next.service.receipt(t.client.scope, request.command.id()),
        Ok(None)
    );
    next.close();
}

// Advance the real SQLite command history exactly between checking the
// writer and sealing admission. The registry must run outside the ledger.
struct RacingResolver<'a> {
    trial: &'a Trial,
    driver: Sessions<'a>,
    sent: std::cell::Cell<bool>,
}

impl<'a> ito_ports::session::DriverResolver for RacingResolver<'a> {
    type Driver = Sessions<'a>;

    fn resolve(&self, session: Session) -> Option<&Self::Driver> {
        assert_eq!(session, self.trial.host.session);
        if !self.sent.replace(true) {
            pause(self.trial);
        }
        Some(&self.driver)
    }
}

#[test]
fn a_pause_committed_during_preflight_keeps_admission_open_for_control() {
    let t = installed();
    let h = &t.host;
    let resolver = RacingResolver {
        trial: &t,
        driver: Sessions::new(&t, None),
        sent: std::cell::Cell::new(false),
    };
    let mut close = h
        .managed_shutdown(&resolver, &t.root, &[t.binding])
        .expect("coordinator");
    assert_eq!(
        close.close(WAIT),
        Err(WorkerError::Storage(StoreFailure::Busy))
    );
    assert!(resolver.driver.calls.borrow().is_empty());
    assert!(!marker(&t).0);
    assert_eq!(t.snapshot().desired(), Desired::Paused);
    assert_eq!(
        h.controls(&t.driver).drive(t.binding),
        Ok(Progress::Applied)
    );
    assert_eq!(close.close(WAIT), Ok(ShutdownState::Clean));
    assert!(marker(&t).0);
}

#[test]
fn a_host_bypassing_the_shared_scheduler_cannot_turn_a_stale_snapshot_into_pending() {
    let t = installed();
    let h = &t.host;
    let before = t.snapshot();
    let sessions = Sessions::new(&t, None);
    let mut close = h
        .managed_shutdown(&sessions, &t.root, &[t.binding])
        .expect("coordinator");
    assert_eq!(close.close(Duration::ZERO), Ok(ShutdownState::TimedOut));
    // An incorrectly wired host must still fail closed at the storage boundary.
    let stray = ito_runtime::Service::new(h.store.clone(), h.session, &Default::default());
    stray
        .submit(
            t.client
                .pause(3, before.execution().task, before.control_version()),
        )
        .expect("out-of-band intent");
    assert_eq!(
        close.close(WAIT),
        Err(WorkerError::Storage(StoreFailure::StalePlan))
    );
    assert!(!marker(&t).0);
    assert_eq!(&*sessions.calls.borrow(), &[(t.binding, "pause")]);
}
