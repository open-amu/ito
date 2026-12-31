//! A withdrawal between control delivery and its first readback is
//! valid for closure alone. Repeated readback cannot retire a newer one.

use super::*;
use ito_ports::control::{
    ControlDriver, ControlStore, Outcome, Pending as ControlPending, StopPageRequest,
};

#[test]
fn confirming_a_selection_does_not_revive_a_close_observed_during_the_control_hold() {
    let t = tracked(pieces::metadata());
    let choice = t.choose(&[file(2)]);
    let input = SelectionInput::new(t.binding, choice).expect("pins");
    t.host
        .files(&t.root)
        .select(t.request(2), input)
        .expect("select");
    assert_eq!(
        t.host
            .controls(&t.driver)
            .drive_selection(t.binding, &t.root),
        Ok(Progress::Uncertain)
    );
    check_readback(
        &t,
        Deferred(NetworkHold::Control),
        Outcome::Selected {
            enabled: vec![false, true, false],
        },
    );
    t.driver.close().expect("close");
}

#[test]
fn a_close_before_resume_readback_expires_but_a_duplicate_cannot_retire_its_successor() {
    let t = tracked(pieces::metadata());
    t.confirm(&[file(2)]);
    reselection::pause(&t, 3);
    let task = t.snapshot();
    t.host
        .service
        .submit(
            t.client
                .resume(4, task.execution().task, task.control_version()),
        )
        .expect("resume");
    assert_eq!(
        t.host.controls(&t.driver).drive(t.binding),
        Ok(Progress::Uncertain)
    );
    // The store still sees the paused binding and can approve only closure.
    check_readback(&t, Ready(CLOSED), Outcome::Applied);
    t.driver.close().expect("close");
}

#[cfg(unix)]
#[test]
fn waiting_for_the_selection_root_keeps_one_confirmed_closure_across_owner_turns() {
    use ito_ports::{
        control::{Proposal, SelectionControlStore, SelectionDriver},
        files::PayloadLease,
    };
    use std::fs;

    let t = tracked(pieces::metadata());
    let policy = configure(&t.host, settings());
    let history = t.host.history;
    let store = &*t.host.store;
    let choice = t.choose(&[file(2)]);
    let input = SelectionInput::new(t.binding, choice.clone()).expect("choice");
    t.host
        .files(&t.root)
        .select(t.request(2), input)
        .expect("select");
    let proposed = t.snapshot();
    let proposal = Proposal::for_binding(&proposed, t.binding).expect("selection");
    let (_, base, payloads) = store
        .selection_files(history, t.binding, choice.key())
        .expect("group");
    let lease = PayloadLease::acquire(&t.root, base, payloads).expect("pins");
    let action = store
        .begin_selection(history, proposal, &lease)
        .expect("one grant");

    // Force a retry at installation after the grant. Each owner turn
    // still owes readback for any closed assignment it received.
    let scratch = ManagedDir::new().expect("temporary directory");
    let held = scratch.path().join("held");
    fs::rename(t.dir.path(), &held).expect("move after grant");
    let sent = t.driver.select(action, &choice, lease.into_handle());
    assert_eq!(sent.outcome, Outcome::Unknown);
    assert_eq!(
        store.finish_control(history, action, sent),
        Ok(Progress::Uncertain)
    );
    let worker = t.host.network().with_drivers(&t.driver);
    let evidence = NetworkContext {
        driver: Driver::tracker_capabilities(),
        ..context()
    };
    let turns = std::array::from_fn::<_, 5, _>(|_| {
        let target = worker.prepare(&policy, t.binding).expect("current");
        let result = worker.drive(&target, evidence).expect("closure");
        let status = store.network_status(history, t.binding).expect("readback");
        (result, status.latest.expect("issued"))
    });
    fs::rename(&held, t.dir.path()).expect("restore original root");
    let first = &turns[0].1;
    for (result, record) in &turns {
        assert_eq!(*result, Deferred(NetworkHold::Control));
        assert_eq!(record.phase, NetworkPhase::Confirmed);
        assert_eq!(record, first);
    }
    assert_eq!(first.action.settings(), CLOSED);
    assert_eq!(t.snapshot(), proposed);
    assert_eq!(t.drive(), Progress::Applied);
    denied(&t, &first.action);
    let fresh = withdraw(&t);
    assert!(fresh.sequence > first.action.sequence);
    assert_eq!(t.driver.replace_listener(&fresh, Some(listener())), Ok(()));
    t.driver.close().expect("close");
}

fn check_readback(t: &Trial, expected: NetworkProgress, repeated: Outcome) {
    // Finish physical work but leave the original acknowledgement outstanding.
    assert!(!t.settle().paused);
    assert_eq!(t.driver.network_hold(t.binding), Some(NetworkHold::Control));
    let pending = t
        .host
        .store
        .control_snapshot(t.host.history, t.binding)
        .expect("control");
    let Some(ControlPending::Inspect { action, offset }) = pending.pending else {
        panic!("expected a committed inspection")
    };
    let policy = configure(&t.host, settings());
    let held = step(t, &policy, expected);
    assert!(!held.needs_activation());
    denied(t, &held);
    assert_eq!(t.drive(), Progress::Applied);
    assert_eq!(t.driver.network_hold(t.binding), None);
    let confirmed = t.snapshot();
    assert_eq!(confirmed.control_version(), held.control_version);
    assert!(confirmed.revision().get() > held.revision.get());
    denied(t, &held);
    assert_eq!(inbound(&t.driver), NetworkCapabilities::NONE);

    let fresh = withdraw(t);
    assert!(fresh.sequence > held.sequence);
    let report = t
        .driver
        .inspect_control(action, StopPageRequest { offset, limit: 1 });
    assert_eq!(report.action, action);
    assert_eq!(report.outcome, repeated);
    observed(&t.driver, &fresh, CLOSED);
    assert_eq!(t.driver.replace_listener(&fresh, Some(listener())), Ok(()));
    assert_eq!(inbound(&t.driver), [Listen, Utp].into());
    assert_eq!(t.snapshot(), confirmed);
}
