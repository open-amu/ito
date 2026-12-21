//! A removed task can retire its writer without waiting for a priority
//! readback. The grant replaces only the selected action, never the claim.

use super::*;
use ito_engine::control::{Work, plan_control};
use ito_ports::control::Pending;

fn remove_during_selection(t: &Trial) -> Report {
    let receipt = t
        .host
        .files(&t.root)
        .select(t.request(2), t.input(choice(&[file(7)])))
        .expect("selection");
    let worker = t.host.controls(&t.driver);
    t.driver.lose_reply.set(true);
    assert_eq!(
        worker.drive_selection(t.binding, &t.root),
        Ok(Progress::Uncertain)
    );
    t.host
        .service
        .submit(t.client.remove(3, receipt.task, receipt.control_version))
        .expect("remove");
    t.driver.report()
}

#[test]
fn removal_stops_the_writer_without_waiting_for_a_lost_selection_readback() {
    let mut t = Trial::new();
    let readback = remove_during_selection(&t);
    let removed = t.snapshot();
    let task = removed.execution().task;
    let worker = t.host.controls(&t.driver);
    assert_eq!(t.host.files(&t.root).release(task), Ok(false));
    assert_eq!(worker.drive(t.binding), Ok(Progress::Drained));
    assert_eq!(t.driver.inspections.get(), 0);
    assert_eq!(t.driver.sends.get(), 1);
    assert_eq!(worker.observe(readback.clone()), Ok(Progress::Idle));
    assert_eq!(worker.drive(t.binding), Ok(Progress::Idle));
    assert_eq!(t.snapshot(), removed);
    assert_eq!(t.counts(), (1, 1, 1, 1));
    assert_eq!(t.host.files(&t.root).release(task), Ok(true));
    let released = t.snapshot();
    assert!(released.is_released());
    t.host.close();
    t.host = t.db.reopen();
    assert_eq!(
        t.host.controls(&t.driver).observe(readback),
        Ok(Progress::Idle)
    );
    assert_eq!(t.snapshot(), released);
    assert_eq!(t.counts(), (1, 1, 0, 1));
}

fn plan_stop(t: &Trial) -> Proposal {
    let facts = t
        .host
        .store
        .control_snapshot(t.host.history, t.binding)
        .expect("facts");
    let Work::Dispatch(proposal) = plan_control(t.binding, facts).expect("planned") else {
        panic!("expected a stop grant proposal")
    };
    proposal
}

#[test]
fn an_old_stop_proposal_cannot_interrupt_an_action_after_its_reply_committed() {
    let t = Trial::new();
    let readback = remove_during_selection(&t);
    let proposal = plan_stop(&t);
    let worker = t.host.controls(&t.driver);
    let removed = t.snapshot();
    assert_eq!(worker.observe(readback), Ok(Progress::Applied));
    assert_eq!(t.snapshot(), removed);
    assert_eq!(
        t.host.store.begin_control(t.host.history, proposal),
        Err(StoreFailure::StalePlan)
    );
    assert_ne!(plan_stop(&t), proposal);
    assert_eq!(worker.drive(t.binding), Ok(Progress::Drained));
}

#[test]
fn a_racing_selection_lookup_cannot_change_the_stop_or_release_its_claim() {
    let t = Trial::new();
    let readback = remove_during_selection(&t);
    let removed = t.snapshot();
    let store = &t.host.store;
    let history = t.host.history;
    let proposal = plan_stop(&t);
    let stop = store.begin_control(history, proposal).expect("one stop");
    assert!(stop.id > readback.action.id);
    assert_eq!(
        store.begin_control(history, proposal),
        Err(StoreFailure::StalePlan)
    );
    for outcome in [
        readback.outcome,
        Outcome::NotApplied,
        Outcome::PauseRequired,
        Outcome::Unknown,
    ] {
        let action = readback.action;
        assert_eq!(
            store.finish_control(history, action, Report { action, outcome }),
            Ok(Progress::Idle)
        );
        assert_eq!(
            store
                .control_snapshot(history, t.binding)
                .expect("facts")
                .pending,
            Some(Pending::Dispatching)
        );
        assert_eq!(t.snapshot(), removed);
        assert_eq!(
            t.host.files(&t.root).release(removed.execution().task),
            Ok(false)
        );
    }
}
