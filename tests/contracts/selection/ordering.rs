//! A receipt orders the user's choices. Only the matching action and complete
//! readback may change the priority observation, including after interruption.
use super::*;
use ito_ports::control::Pending;
use ito_runtime::WorkerError;

#[test]
fn lost_or_partial_replies_allow_only_inspection_of_the_same_action() {
    for first in [
        Outcome::Unknown,
        Outcome::Applied,
        Outcome::Selected {
            enabled: vec![true, false],
        },
    ] {
        let mut t = Trial::new();
        let input = t.input(choice(&[file(u64::MAX)]));
        let key = input.choice().key();
        let receipt = t
            .host
            .files(&t.root)
            .select(t.request(2), input)
            .expect("accepted");
        let task = t.snapshot();
        let proposal = Proposal::for_binding(&task, t.binding).expect("plan");
        assert_eq!(
            t.host.store.begin_control(t.host.history, proposal),
            Err(StoreFailure::InvalidPlan)
        );
        assert_eq!(
            t.host.controls(&t.driver).drive(t.binding),
            Ok(Progress::SelectionRequired)
        );
        let mismatched = matches!(first, Outcome::Selected { .. });
        t.driver.response.replace(Some(first));
        let sent = t
            .host
            .controls(&t.driver)
            .drive_selection(t.binding, &t.root);
        if mismatched {
            assert_eq!(sent, Err(WorkerError::UnmatchedReply));
        } else {
            assert_eq!(sent, Ok(Progress::Uncertain));
        }
        let report = t.driver.report();
        assert_eq!(t.snapshot(), task);
        assert_eq!(task.selection(), Some(SelectionStatus::Pending(key)));
        assert_eq!(t.counts(), (1, 1, 1, 1));
        t.host.close();
        t.host = t.db.reopen();
        let facts = t
            .host
            .store
            .control_snapshot(t.host.history, t.binding)
            .expect("recovered");
        assert_eq!(
            facts.pending,
            Some(Pending::Inspect {
                action: report.action,
                offset: 0
            })
        );
        let worker = t.host.controls(&t.driver);
        assert_eq!(worker.drive(t.binding), Ok(Progress::Applied));
        let confirmed = t.snapshot();
        assert_eq!(confirmed.selection(), Some(SelectionStatus::Confirmed(key)));
        assert_eq!(confirmed.revision().get(), receipt.revision.get() + 1);
        assert_eq!(worker.observe(report.clone()), Ok(Progress::Applied));
        assert_eq!(
            worker.observe(Report {
                action: report.action,
                outcome: Outcome::Selected {
                    enabled: vec![false, true, false]
                }
            }),
            Err(StoreFailure::UnmatchedReply.into())
        );
        assert_eq!(t.snapshot(), confirmed);
        assert_eq!(t.driver.sends.get(), 1);
        assert_eq!(t.driver.inspections.get(), 1);
        assert_eq!(t.counts(), (1, 1, 1, 1));
    }
}

#[test]
fn removal_during_an_uncertain_selection_retires_the_action_without_confirming_it() {
    let t = Trial::new();
    let request = t.request(2);
    let input = t.input(choice(&[file(7)]));
    let receipt = t
        .host
        .files(&t.root)
        .select(request.clone(), input.clone())
        .expect("selection");
    let worker = t.host.controls(&t.driver);
    t.driver.response.replace(Some(Outcome::Unknown));
    assert_eq!(
        worker.drive_selection(t.binding, &t.root),
        Ok(Progress::Uncertain)
    );
    t.host
        .service
        .submit(t.client.remove(3, receipt.task, receipt.control_version))
        .expect("removed");
    let removed = t.snapshot();
    assert_eq!(worker.observe(t.driver.report()), Ok(Progress::Applied));
    assert_eq!(t.snapshot(), removed);
    assert_eq!(t.host.files(&t.root).release(receipt.task), Ok(false));
    assert_eq!(worker.drive(t.binding), Ok(Progress::Drained));
    assert_eq!(t.host.files(&t.root).release(receipt.task), Ok(true));
    assert_eq!(t.counts(), (1, 1, 0, 1));
    assert_eq!(t.host.files(&t.root).select(request, input), Ok(receipt));
    assert_eq!(worker.observe(t.driver.report()), Ok(Progress::Applied));
    assert!(t.snapshot().is_released());
    assert_eq!(t.driver.sends.get(), 1);
}

#[test]
fn pause_has_priority_and_resume_waits_for_confirmation() {
    let t = Trial::new();
    let receipt = t
        .host
        .files(&t.root)
        .select(t.request(2), t.input(choice(&[file(7)])))
        .expect("set");
    let paused = t
        .host
        .service
        .submit(t.client.pause(3, receipt.task, receipt.control_version))
        .expect("pause");
    let worker = t.host.controls(&t.driver);
    assert_eq!(
        worker.drive_selection(t.binding, &t.root),
        Err(StoreFailure::InvalidPlan.into())
    );
    assert_eq!(worker.drive(t.binding), Ok(Progress::Applied));
    assert_eq!(t.driver.sends.get(), 0);
    assert_eq!(
        worker.drive_selection(t.binding, &t.root),
        Ok(Progress::Applied)
    );
    assert_eq!(t.snapshot().writers().binding_paused(t.binding), Some(true));
    assert_eq!(worker.drive(t.binding), Ok(Progress::Idle));
    let resumed = t
        .host
        .service
        .submit(t.client.resume(4, receipt.task, paused.control_version))
        .expect("resume");
    assert_eq!(t.snapshot().control_version(), resumed.control_version);
    assert_eq!(worker.drive(t.binding), Ok(Progress::Applied));
    assert_eq!(worker.drive(t.binding), Ok(Progress::Idle));
    assert_eq!(t.driver.sends.get(), 1);
}

#[test]
fn a_pending_choice_can_only_inspect_an_earlier_unsettled_pause() {
    use ito_runtime::RecoveryState;
    use std::num::NonZeroU16;

    let t = Trial::new();
    let receipt = t
        .host
        .files(&t.root)
        .select(t.request(2), t.input(choice(&[file(7)])))
        .expect("choice");
    let paused = t
        .host
        .service
        .submit(t.client.pause(3, receipt.task, receipt.control_version))
        .expect("pause");
    let proposal = Proposal::for_binding(&t.snapshot(), t.binding).expect("pause proposal");
    let action = t
        .host
        .store
        .begin_control(t.host.history, proposal)
        .expect("call");
    let unknown = Report {
        action,
        outcome: Outcome::Unknown,
    };
    assert_eq!(
        t.host
            .store
            .finish_control(t.host.history, action, unknown.clone()),
        Ok(Progress::Uncertain)
    );
    t.driver.last.replace(Some(unknown));
    t.host
        .service
        .submit(t.client.resume(4, receipt.task, paused.control_version))
        .expect("resume");

    let page = t
        .host
        .recovery(&t.driver)
        .recover_page(None, NonZeroU16::MIN)
        .expect("recover");
    assert_eq!(page[0].state, Ok(RecoveryState::SelectionPending));
    assert_eq!(t.driver.inspections.get(), 1);
    t.driver.last.replace(Some(Report {
        action,
        outcome: Outcome::Applied,
    }));
    let worker = t.host.controls(&t.driver);
    assert_eq!(
        worker.drive_selection(t.binding, &t.root),
        Ok(Progress::Applied)
    );
    assert!(t.snapshot().writers().all_paused());
    assert_eq!(t.driver.inspections.get(), 2);
    assert_eq!(t.driver.sends.get(), 0);
    assert_eq!(t.counts(), (1, 1, 1, 0));
    assert_eq!(
        worker.drive_selection(t.binding, &t.root),
        Ok(Progress::Applied)
    );
    assert_eq!(t.driver.sends.get(), 1);
    assert_eq!(t.counts(), (1, 1, 1, 1));
    assert_eq!(worker.drive(t.binding), Ok(Progress::Applied));
    assert!(!t.snapshot().writers().all_paused());
}
