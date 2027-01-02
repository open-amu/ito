//! Isolate each exit from the others. A later successful motion or poll
//! must not hide a leaked exemption for the next write of the same piece.

use super::*;
use crate::backend::transfer::checkpoint::Submission;
use std::sync::atomic::Ordering;

fn outstanding(byte: u8, installs: usize) -> (Libtorrent<Writer>, Action, Selection, Arc<Gate>) {
    let gate = Arc::new(Gate::new(installs));
    gate.release();
    let writer = Writer::new(Fault::Sync, Arc::from([byte]), Arc::clone(&gate));
    let (driver, pause, choice) = selected(writer, SINGLE_BYTE);
    driver.control(pause, PAGE);
    wait(|| (driver.inspect_control(pause, PAGE).outcome == Outcome::Applied).then_some(()));
    assert_eq!(
        driver.recheck(pause.history, pause.binding, &choice, &scan()),
        Ok(PENDING)
    );
    settled(&driver, pause.binding);
    assert_eq!(gate.writes.load(Ordering::Acquire), 0);
    assert_eq!(gate.reads.load(Ordering::Acquire), 2);
    (driver, pause, choice, gate)
}

fn next_write(driver: &Libtorrent<Writer>, binding: Binding, gate: &Gate, byte: u8) {
    driver
        .call(move |owner| {
            let live = owner.lifetime.access(binding).expect("live");
            live.restart
                .write(&mut live.disk, 0, &[byte])
                .expect("ordinary write");
        })
        .expect("owner");
    assert_eq!(gate.writes.load(Ordering::Acquire), 1);
}

#[test]
fn a_failed_hash_clears_the_exemption_before_the_host_polls() {
    let (driver, pause, choice, gate) = outstanding(b'b', 1);
    assert_eq!(driver.have(pause.binding, 0), Ok(false));
    next_write(&driver, pause.binding, &gate, b'b');
    assert_eq!(
        driver.recheck(pause.history, pause.binding, &choice, &scan()),
        Ok(MISSING)
    );
    driver.close().expect("close");
}

#[test]
fn clearing_a_settled_piece_revokes_its_files_even_after_an_old_page_is_polled() {
    let (driver, pause, choice, _) = outstanding(b'a', 1);
    let binding = pause.binding;
    let file = choice.files()[0];
    let check = || driver.recheck(pause.history, binding, &choice, &scan());
    assert_eq!(check(), Ok(VERIFIED));
    let evidence = |clear| {
        driver
            .call(move |owner| {
                let live = owner.lifetime.access(binding).expect("paused picker");
                if clear {
                    assert!(live.scanned(0));
                    live.restart.admit(file, 0..1);
                    live.restart.clear(0);
                }
                (live.scanned(0), live.restart.opened(file))
            })
            .expect("owner")
    };
    assert_eq!(evidence(true), (false, false));
    assert_eq!(check(), Ok(MISSING));
    assert_eq!(evidence(false), (false, false));
    driver.close().expect("close");
}

#[test]
fn a_successful_poll_restores_writes_and_a_seal_flushes_even_without_downloads() {
    let (driver, pause, choice, gate) = outstanding(b'a', 1);
    assert_eq!(
        driver.recheck(pause.history, pause.binding, &choice, &scan()),
        Ok(VERIFIED)
    );
    let before = gate.flushes.load(Ordering::Acquire);
    let capture = driver
        .capture(pause.history, pause.binding, &choice, true)
        .expect("seal");
    assert_eq!(capture.verified, [true]);
    assert_eq!(gate.flushes.load(Ordering::Acquire), before + 1);
    assert_eq!(gate.writes.load(Ordering::Acquire), 0);
    next_write(&driver, pause.binding, &gate, b'a');
    driver.close().expect("close");
}

#[test]
fn resuming_before_the_last_poll_restores_writes() {
    let (driver, pause, _, gate) = outstanding(b'a', 1);
    let resume = Action {
        id: NonZeroU64::new(3).expect("action"),
        kind: ActionKind::Resume,
        ..pause
    };
    driver.control(resume, PAGE);
    wait(|| (driver.inspect_control(resume, PAGE).outcome == Outcome::Applied).then_some(()));
    next_write(&driver, pause.binding, &gate, b'a');
    driver.close().expect("close");
}

#[test]
fn starting_transfer_alone_retires_the_exemption_before_the_first_write_ticket() {
    let gate = Arc::new(Gate::new(1));
    gate.release();
    let writer = Writer::new(Fault::Sync, Arc::from(*b"a"), Arc::clone(&gate));
    let (driver, action, choice) = selected(writer, SINGLE_BYTE);
    let binding = action.binding;
    let execution = binding.attempt.execution;
    let task = ito_domain::Task::new(
        execution.task,
        execution.id,
        execution.session,
        Download {
            source: SourceId::new(1).expect("source"),
            output: OutputId::new(1).expect("output"),
        },
    )
    .dispatch(binding.attempt)
    .expect("dispatch")
    .bind(binding)
    .expect("bind")
    .0;
    let proof = choice
        .confirm(choice.manifest(), choice.selection_version(), &[true])
        .expect("proof");
    let task = task
        .select(execution.task, task.control_version(), &choice)
        .expect("select")
        .confirm_selection(binding, &proof)
        .expect("readback")
        .expect("confirmed");
    // Isolate the transfer gate from the independent resume guard.
    driver
        .call(move |owner| {
            owner
                .lifetime
                .access(binding)
                .expect("live")
                .restart
                .submission = Submission::Hashing(0);
        })
        .expect("owner");
    driver.submit_piece(&task, 0, vec![b'a']).expect("transfer");
    settled(&driver, binding);
    assert_eq!(gate.writes.load(Ordering::Acquire), 1);
    assert_eq!(driver.have(binding, 0), Ok(true));
    driver.close().expect("close");
}

fn replace(prepared: bool) {
    let (driver, pause, first, gate) = outstanding(b'a', 2);
    gate.prepared.store(prepared, Ordering::Release);
    let next = first.for_recheck(first.key()).expect("replacement");
    let change = Action {
        id: NonZeroU64::new(3).expect("action"),
        kind: ActionKind::Select(next.key()),
        ..pause
    };
    driver.select(change, &next, Pins);
    wait(|| {
        matches!(
            driver.inspect_control(change, PAGE).outcome,
            Outcome::Selected { .. }
        )
        .then_some(())
    });
    assert_eq!(gate.writes.load(Ordering::Acquire), 1);
    assert_eq!(driver.have(pause.binding, 0), Ok(true));
    driver.close().expect("close");
}

#[test]
fn direct_reselection_writes_the_retained_piece_to_the_new_pins() {
    replace(false);
}

#[test]
fn exchanging_the_layout_writes_the_retained_piece_to_the_new_pins() {
    replace(true);
}

#[test]
fn retirement_revokes_an_unpolled_candidate_before_releasing_the_writer() {
    let (driver, pause, _, gate) = outstanding(b'a', 1);
    let binding = pause.binding;
    driver
        .call(move |owner| {
            let live = owner.lifetime.access(binding).expect("live");
            live.stop_activity().expect("stop");
            assert!(matches!(live.restart.submission, Submission::Retired));
        })
        .expect("owner");
    assert_eq!(gate.writes.load(Ordering::Acquire), 0);
    driver.close().expect("close");
}
