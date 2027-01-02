//! A lost root after the selection grant cannot authorize a second change.
//! Removal may supersede the first, but still needs both groups to close.

use super::*;
use ito_ports::{
    acceptance::Receipt,
    control::{
        Action, ActionKind, ControlDriver, Outcome, Proposal, SelectionControlStore,
        SelectionDriver, StopPageRequest,
    },
    files::PayloadLease,
};
use std::fs;

#[test]
fn a_granted_selection_waits_for_the_original_root_and_confirms_once() {
    confirm(Choice::First, Output::Missing);
}

#[test]
fn a_paused_replacement_waits_for_the_root_and_keeps_the_writer_paused() {
    confirm(Choice::Replacement, Output::Missing);
}

#[test]
fn a_missing_root_before_copying_a_verified_piece_keeps_the_granted_replacement() {
    confirm(Choice::Verified, Output::Missing);
}

#[test]
fn removal_before_the_root_returns_supersedes_the_granted_choice() {
    for choice in [Choice::First, Choice::Replacement, Choice::Verified] {
        remove(choice, Stop::AfterReturn, Output::Missing);
    }
}

#[test]
fn a_stop_during_the_outage_waits_for_both_groups_before_releasing_files() {
    for choice in [Choice::First, Choice::Replacement, Choice::Verified] {
        remove(choice, Stop::WhileAway, Output::Missing);
    }
}

#[test]
fn a_stop_can_close_a_deleted_uninstalled_candidate_when_the_original_root_returns() {
    use ito_ports::files::FileStore;
    let t = Trial::new(pieces::metadata(), 64);
    let outage = interrupt(&t, &Choice::First, Output::Missing);
    let task = outage.receipt.task;
    let claim = t.host.store.manifest(t.host.history, task).expect("claim");
    let folder = outage.scratch.path().join("output").join(claim.name());
    let path = fs::read_dir(folder)
        .expect("folder")
        .map(|entry| entry.expect("file").path())
        .find(|path| {
            path.file_name()
                .expect("name")
                .to_string_lossy()
                .starts_with("payload-")
        })
        .expect("candidate");
    fs::remove_file(path).expect("deleted while away");
    t.host
        .service
        .submit(t.client.remove(6, task, outage.receipt.control_version))
        .expect("remove");
    assert_eq!(
        t.host.controls(&t.driver).drive(t.binding),
        Ok(Progress::Uncertain)
    );
    assert!(!t.snapshot().is_released());
    outage.restore(&t);
    assert_eq!(t.drive(), Progress::Drained);
    assert_eq!(t.host.files(&t.root).release(task), Ok(true));
    t.driver.close().expect("join");
}

#[test]
fn a_foreign_output_cannot_consume_a_grant_or_a_retained_piece() {
    for choice in [Choice::First, Choice::Replacement, Choice::Verified] {
        confirm(choice, Output::Foreign);
    }
}

#[test]
fn an_empty_replacement_cannot_release_the_installed_or_pending_group() {
    for choice in [Choice::First, Choice::Replacement, Choice::Verified] {
        remove(choice, Stop::WhileAway, Output::Foreign);
    }
}

enum Output {
    Missing,
    Foreign,
}

enum Choice {
    First,
    Replacement,
    Verified,
}

enum Stop {
    WhileAway,
    AfterReturn,
}

const PAGE: StopPageRequest = StopPageRequest {
    offset: 0,
    limit: 1,
};

struct Outage {
    scratch: ManagedDir,
    output: Output,
    request: Request,
    receipt: Receipt,
    input: SelectionInput,
    action: Action,
}

impl Outage {
    fn restore(&self, t: &Trial) {
        if matches!(self.output, Output::Foreign) {
            // Only an untouched empty directory can be removed this way.
            fs::remove_dir(t.dir.path()).expect("replacement still empty");
        }
        fs::rename(self.scratch.path().join("output"), t.dir.path()).expect("return original root");
    }
}

fn interrupt(t: &Trial, change: &Choice, output: Output) -> Outage {
    let choice = match change {
        Choice::First => t.choose(&[file(2)]),
        Choice::Replacement | Choice::Verified => {
            let first = t.choose(&[file(1)]);
            let task = t.accept(2, first.clone());
            if matches!(change, Choice::Verified) {
                t.driver
                    .submit_piece(&task, 0, pieces::first())
                    .expect("first piece");
                assert_eq!(t.settle().piece, PieceState::Idle);
                assert_eq!(t.driver.have(t.binding, 0), Ok(true));
            }
            crate::reselection::pause(t, 3);
            first
                .replace(first.manifest_id(), first.selection_version(), &[file(2)])
                .expect("change")
        }
    };
    let binding = t.binding;
    let store = &*t.host.store;
    let history = t.host.history;
    let inspect = || store.control_snapshot(history, binding).expect("snapshot");
    let input = SelectionInput::new(binding, choice.clone()).expect("choice");
    let files = t.host.files(&t.root);
    let request = t.request(4);
    let receipt = files
        .select(request.clone(), input.clone())
        .expect("requested");
    if matches!(change, Choice::Replacement | Choice::Verified) {
        t.host
            .service
            .submit(t.client.resume(5, receipt.task, receipt.control_version))
            .expect("request resume");
    }
    let before = inspect();
    let proposal = Proposal::for_binding(&before.task, binding).expect("selection");
    let (_, base, payloads) = store
        .selection_files(history, binding, choice.key())
        .expect("group");
    let lease = PayloadLease::acquire(&t.root, base, payloads).expect("original pins");
    let action = store
        .begin_selection(history, proposal, &lease)
        .expect("one grant");
    assert_eq!(inspect().pending, Some(Pending::Dispatching));

    // Move only after the grant. Installation must still audit the original pins.
    let scratch = ManagedDir::new().expect("sibling");
    fs::rename(t.dir.path(), scratch.path().join("output")).expect("move after grant");
    if matches!(output, Output::Foreign) {
        ito_contracts::create_private_directory(t.dir.path()).expect("unrelated private directory");
    }
    let sent = t.driver.select(action, &choice, lease.into_handle());
    assert_eq!(sent.outcome, Outcome::Unknown);
    assert_eq!(
        store.finish_control(history, action, sent),
        Ok(Progress::Uncertain)
    );
    let totals = t.db.totals();
    for _ in 0..2 {
        let report = t.driver.inspect_control(action, PAGE);
        assert_eq!(report.outcome, Outcome::Unknown);
        assert_eq!(
            store.finish_control(history, action, report),
            Ok(Progress::Uncertain)
        );
        let held = inspect();
        assert_eq!(held.pending, Some(Pending::Inspect { action, offset: 0 }));
        assert_eq!(held.task, before.task);
        assert_eq!(held.claim, before.claim);
        assert_eq!(t.db.totals(), totals);
        assert_eq!(
            t.driver.submit_piece(&held.task, 0, pieces::first()),
            Err(DriverError::Unauthorized)
        );
    }
    Outage {
        scratch,
        output,
        request,
        receipt,
        input,
        action,
    }
}

fn confirm(change: Choice, output: Output) {
    let t = Trial::new(pieces::metadata(), 64);
    let outage = interrupt(&t, &change, output);
    let Outage {
        action, receipt, ..
    } = outage;
    let files = t.host.files(&t.root);
    let binding = t.binding;
    let store = &*t.host.store;
    let history = t.host.history;
    let inspect = || store.control_snapshot(history, binding).expect("snapshot");
    let before = inspect();
    let totals = t.db.totals();
    outage.restore(&t);
    let applied = wait(|| {
        let report = t.driver.inspect_control(action, PAGE);
        if report.outcome == Outcome::Unknown {
            if let Err(error) = t.driver.pump(binding) {
                assert_eq!(
                    error,
                    DriverError::Pending,
                    "the granted selection can still finish"
                );
            }
            return None;
        }
        Some(report)
    });
    assert!(matches!(applied.outcome, Outcome::Selected { .. }));
    assert_eq!(
        store.finish_control(history, action, applied),
        Ok(Progress::Applied)
    );
    let after = inspect();
    assert_eq!(after.pending, None);
    assert_eq!(after.claim, before.claim);
    assert_eq!(
        after.task.selection(),
        Some(SelectionStatus::Confirmed(outage.input.choice().key()))
    );
    assert_eq!(after.task.control_version(), before.task.control_version());
    assert_eq!(
        after.task.revision().get(),
        before.task.revision().get() + 1
    );
    assert_eq!(files.select(outage.request, outage.input), Ok(receipt));
    assert_eq!(
        t.db.totals(),
        ito_contracts::Totals {
            events: totals.events + 1,
            ..totals
        }
    );

    if matches!(change, Choice::Replacement | Choice::Verified) {
        assert!(t.settle().paused);
        if matches!(change, Choice::Verified) {
            assert_eq!(t.driver.have(binding, 0), Ok(true));
        }
        assert_eq!(after.task.writers().binding_paused(binding), Some(true));
        assert_eq!(t.drive(), Progress::Applied);
        assert!(!t.settle().paused);
    }
    assert_eq!(
        t.host.controls(&t.driver).drive(binding),
        Ok(Progress::Idle)
    );
    if !matches!(change, Choice::Verified) {
        t.driver
            .submit_piece(&t.snapshot(), 0, pieces::first())
            .expect("verified routing");
    }
    assert_eq!(t.settle().piece, PieceState::Idle);
    assert_eq!(t.driver.have(binding, 0), Ok(true));
    crate::reselection::pause(&t, 6);
    let paused = t.snapshot();
    t.host
        .service
        .submit(t.client.remove(7, receipt.task, paused.control_version()))
        .expect("remove");
    assert_eq!(t.drive(), Progress::Drained);
    assert_eq!(files.release(receipt.task), Ok(true));
    t.driver.close().expect("join");
}

fn remove(change: Choice, stop: Stop, output: Output) {
    let t = Trial::new(pieces::metadata(), 64);
    let outage = interrupt(&t, &change, output);
    let task = outage.receipt.task;
    let binding = t.binding;
    let controls = t.host.controls(&t.driver);
    let files = t.host.files(&t.root);
    t.host
        .service
        .submit(t.client.remove(6, task, t.snapshot().control_version()))
        .expect("remove");
    if matches!(stop, Stop::WhileAway) {
        let inspect = || {
            t.host
                .store
                .control_snapshot(t.host.history, binding)
                .expect("snapshot")
        };
        assert_eq!(controls.drive(binding), Ok(Progress::Uncertain));
        let removing = inspect();
        let Some(Pending::Inspect { action, offset: 0 }) = removing.pending else {
            panic!("missing stop inspection")
        };
        assert_eq!(action.kind, ActionKind::Stop);
        let totals = t.db.totals();
        assert_eq!(controls.drive(binding), Ok(Progress::Uncertain));
        let held = inspect();
        assert_eq!(held.pending, removing.pending);
        assert_eq!(held.task, removing.task);
        assert_eq!(held.claim, removing.claim);
        assert_eq!(t.db.totals(), totals);
    }
    outage.restore(&t);
    assert_eq!(files.release(task), Ok(false));
    assert_eq!(t.drive(), Progress::Drained);
    assert_eq!(t.driver.pump(binding), Err(DriverError::Closed));
    let late = t.driver.inspect_control(outage.action, PAGE);
    assert_eq!(late.outcome, Outcome::Unknown);
    assert_eq!(controls.observe(late), Ok(Progress::Idle));
    assert_eq!(files.release(task), Ok(true));
    t.driver.close().expect("join");
}
