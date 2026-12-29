//! A restart resets the native counters. Only a verified terminal sample
//! closes the old interval, and closing a later one cannot fill an old gap.

use super::*;
use ito_domain::{BindingId, SharingCondition, SharingDecision};

const GIB: u64 = 1 << 30;

fn replacement(generation: u64) -> Binding {
    let mut binding = fixtures::binding();
    binding.id = BindingId::new(42 + generation).expect("fresh binding");
    let owner = &mut binding.attempt.execution;
    owner.id = ExecutionId::new(9 + generation).expect("fresh execution");
    owner.generation = Generation::new(generation).expect("generation");
    owner.session.epoch = InstanceEpoch::new(2 + generation).expect("epoch");
    binding
}

#[test]
fn only_an_unsealed_retirement_can_start_a_later_meter_without_predecessor_totals() {
    let (task, original, choice, mut capture) = observation();
    let writer = replacement(2);
    let bound = task
        .retire(
            writer.attempt.execution,
            ito_domain::RetirementCompletion::Discard,
        )
        .expect("retire")
        .dispatch(writer.attempt)
        .expect("dispatch")
        .bind(writer)
        .expect("bind")
        .0;
    let receipt = choice
        .confirm(
            choice.manifest(),
            choice.selection_version(),
            &[true, false],
        )
        .expect("readback");
    let paused = bound.observed_pause(writer, true).expect("pause");
    let ready = paused
        .confirm_selection(writer, &receipt)
        .expect("readback")
        .expect("choice");
    assert!(ready.needs_full_recheck());
    assert!(sample_capture(writer, &capture, 3, None).is_err());
    assert!(sample_task_capture(&paused, writer, &capture, 3, None).is_err());
    assert!(sample_task_capture(&ready, original, &capture, 3, None).is_err());
    capture.uploaded_bytes = 8;
    capture.active_ms = 2;
    let fresh = sample_task_capture(&ready, writer, &capture, 3, None).expect("first observation");
    assert_eq!(fresh.downloaded_bytes(), 4);
    assert_eq!(fresh.uploaded_bytes(), 8);
    assert_eq!(fresh.active_ms(), 2);
    assert!(fresh.gaps().download && fresh.gaps().upload && fresh.gaps().active);
    assert_eq!(fresh.ratio(), None);
    assert!(!fresh.clock_rebased());
    let serial = ready
        .checkpoint(
            writer,
            choice.key(),
            CheckpointSerial::new(1).expect("serial"),
            ito_domain::SelectionProgress::new(Completion::WantedOnly, 4, 4).expect("progress"),
        )
        .expect("sealed");
    assert_eq!(
        sample_task_capture(&serial, writer, &capture, 4, None),
        Err(DomainError::InvalidSharingHistory.into())
    );
    let prior = MeterBaseline::Drained(sample(original, 14, 5, None).expect("sealed on original"));
    let history =
        sample_task_capture(&ready, writer, &capture, 3, Some(&prior)).expect("retained baseline");
    assert_eq!(history.downloaded_bytes(), 18);
    assert!(history.is_complete());
    let first_sealed = task
        .checkpoint(
            original,
            choice.key(),
            CheckpointSerial::new(1).expect("serial"),
            ito_domain::SelectionProgress::new(Completion::WantedOnly, 4, 4).expect("progress"),
        )
        .expect("original seal");
    assert_eq!(
        sample_task_capture(&first_sealed, original, &capture, 4, None),
        Err(DomainError::InvalidSharingHistory.into())
    );
}

#[test]
fn a_drained_handoff_stops_at_six_gib_but_a_missing_tail_stays_unknown_across_later_drains() {
    let (_, first, _, mut capture) = observation();
    let goal = SharingGoal::any(&[SharingCondition::Ratio {
        uploaded: 3,
        downloaded: 2,
    }])
    .expect("1.5");
    capture.downloaded_bytes = 4 * GIB;
    capture.uploaded_bytes = 5 * GIB;
    capture.active_ms = 30;
    let initial = sample_capture(first, &capture, 33, None).expect("first sample");
    assert_eq!(goal.evaluate(&initial, None), SharingDecision::Continue);
    for (source, expected) in [
        (
            MeterBaseline::Drained(initial.clone()),
            SharingDecision::Stop,
        ),
        (MeterBaseline::Open(initial), SharingDecision::HoldForRatio),
    ] {
        capture.downloaded_bytes = 0;
        capture.uploaded_bytes = 0;
        capture.active_ms = 0;
        let second = replacement(2);
        let zero = sample_capture(second, &capture, 1, Some(&source)).expect("recheck");
        assert_eq!(zero.active_counter_ms(), 0);
        assert_eq!(zero.active_ms(), 30);
        assert_eq!(zero.uploaded_bytes(), 5 * GIB);
        assert_eq!(zero.downloaded_bytes(), 4 * GIB);
        assert_eq!(
            goal.evaluate(&zero, None),
            if expected == SharingDecision::Stop {
                SharingDecision::Continue
            } else {
                SharingDecision::HoldForRatio
            }
        );
        capture.uploaded_bytes = GIB;
        capture.active_ms = 2;
        let paused = MeterBaseline::Drained(zero);
        let sent = sample_capture(second, &capture, 3, Some(&paused)).expect("additional GiB");
        assert_eq!(sent.uploaded_bytes(), 6 * GIB);
        assert_eq!(sent.active_ms(), 32);
        assert_eq!(goal.evaluate(&sent, None), expected);
        let final_sample = MeterBaseline::Drained(sent);
        let third = sample(replacement(3), 0, 1, Some(&final_sample)).expect("third writer");
        assert_eq!(goal.evaluate(&third, None), expected);
        assert_eq!(third.gaps(), final_sample.stats().gaps());
    }
}

#[test]
fn draining_unchanged_counters_needs_one_new_serial_and_a_retry_reuses_it() {
    let (task, writer, choice, capture) = observation();
    let stats = sample_capture(writer, &capture, 1, None).expect("sample");
    let open = plan_checkpoint(
        &task,
        choice.clone(),
        capture.clone(),
        MeterBaseline::Open(stats.clone()),
        None,
    )
    .expect("plan")
    .expect("publish");
    let Write::Checkpoint(first) = open.write() else {
        panic!("checkpoint")
    };
    let fence = MeterBaseline::Drained(stats);
    let closed = plan_checkpoint(
        open.next(),
        choice.clone(),
        capture.clone(),
        fence.clone(),
        Some(first),
    )
    .expect("shutdown fence")
    .expect("seal final counters");
    let Write::Checkpoint(second) = closed.write() else {
        panic!("checkpoint")
    };
    assert_eq!(second.serial().get(), 2);
    assert_eq!(first.stats(), second.stats());
    assert_eq!(
        closed.next().revision().get(),
        open.next().revision().get() + 1
    );
    assert_eq!(closed.next().control_version(), task.control_version());
    assert!(
        plan_checkpoint(closed.next(), choice, capture, fence, Some(second))
            .expect("same")
            .is_none()
    );
}
