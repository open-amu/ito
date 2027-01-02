//! Losing a candidate after its grant can only reject a selection
//! while the original picker and pins are still intact.

use super::*;
use ito_ports::{
    control::{
        ControlDriver, Outcome, Proposal, SelectionControlStore, SelectionDriver, StopPageRequest,
    },
    files::PayloadLease,
};
use std::fs;

#[test]
fn deleting_the_first_payload_after_its_grant_leaves_no_picker_and_allows_removal() {
    delete_candidate(Picker::Empty);
}

#[test]
fn deleting_a_granted_replacement_keeps_the_paused_picker_and_its_verified_piece() {
    delete_candidate(Picker::Paused);
}

#[test]
fn a_running_picker_can_still_require_pause_after_a_granted_candidate_disappears() {
    delete_candidate(Picker::Running);
}

#[derive(Clone, Copy)]
enum Picker {
    Empty,
    Paused,
    Running,
}

fn delete_candidate(picker: Picker) {
    let t = Trial::new(pieces::metadata(), 64);
    let choice = if matches!(picker, Picker::Paused | Picker::Running) {
        let first = t.choose(&[file(1)]);
        let task = t.accept(2, first.clone());
        t.driver
            .submit_piece(&task, 0, pieces::first())
            .expect("piece");
        assert_eq!(t.settle().piece, PieceState::Idle);
        if matches!(picker, Picker::Paused) {
            crate::reselection::pause(&t, 3);
        }
        first
            .replace(first.manifest_id(), first.selection_version(), &[file(2)])
            .expect("replace")
    } else {
        t.choose(&[file(2)])
    };
    let binding = t.binding;
    let store = &*t.host.store;
    let history = t.host.history;
    let inspect = || store.control_snapshot(history, binding).expect("control");
    let previous = inspect();
    let input = SelectionInput::new(binding, choice.clone()).expect("choice");
    let files = t.host.files(&t.root);
    let request = t.request(4);
    let receipt = files
        .select(request.clone(), input.clone())
        .expect("requested");
    let proposed = inspect();
    let proposal = Proposal::for_binding(&proposed.task, binding).expect("selection");
    let (_, base, payloads) = store
        .selection_files(history, binding, choice.key())
        .expect("group");
    let path = t
        .dir
        .path()
        .join(base.name())
        .join(&payloads[0].artifact.target.path);
    let lease = PayloadLease::acquire(&t.root, base, payloads).expect("original pins");
    let action = store
        .begin_selection(history, proposal, &lease)
        .expect("one grant");
    assert_eq!(inspect().pending, Some(Pending::Dispatching));
    fs::remove_file(&path).expect("unlink candidate before installation");
    let totals = t.db.totals();
    let sent = t.driver.select(action, &choice, lease.into_handle());
    let result = store.finish_control(history, action, sent).expect("record");
    let (outcome, progress) = match picker {
        Picker::Running => (Outcome::PauseRequired, Progress::PauseRequired),
        Picker::Empty | Picker::Paused => (Outcome::NotApplied, Progress::NotApplied),
    };
    let page = StopPageRequest {
        offset: 0,
        limit: 1,
    };
    if result == Progress::Uncertain {
        let report = wait(|| {
            let report = t.driver.inspect_control(action, page);
            if report.outcome == Outcome::Unknown {
                t.driver.pump(binding).expect("original action can settle");
                return None;
            }
            Some(report)
        });
        assert_eq!(report.outcome, outcome);
        assert_eq!(store.finish_control(history, action, report), Ok(progress));
    } else {
        assert_eq!(result, progress);
    }
    let after = inspect();
    assert_eq!(after.pending, None);
    assert_eq!(after.claim, proposed.claim);
    assert_eq!(after.task.revision().get(), receipt.revision.get() + 1);
    assert_eq!(after.task.control_version(), receipt.control_version);
    assert_eq!(after.task.selection(), previous.task.selection());
    assert_eq!(after.task.latest_selection(), Some(choice.key()));
    assert_eq!(t.driver.inspect_control(action, page).outcome, outcome);
    assert_eq!(files.select(request, input), Ok(receipt));
    assert_eq!(
        t.db.totals(),
        ito_contracts::Totals {
            events: totals.events + 1,
            ..totals
        }
    );
    if matches!(picker, Picker::Paused | Picker::Running) {
        assert_eq!(t.settle().paused, matches!(picker, Picker::Paused));
        assert_eq!(t.driver.have(binding, 0), Ok(true));
    }
    t.host
        .service
        .submit(t.client.remove(5, receipt.task, receipt.control_version))
        .expect("remove");
    assert_eq!(t.drive(), Progress::Drained);
    assert_eq!(files.release(receipt.task), Ok(true));
    assert!(!path.exists());
    t.driver.close().expect("join");
}
