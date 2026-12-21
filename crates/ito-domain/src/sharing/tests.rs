//! Native counters may reset independently. Credited deltas survive only
//! across explicitly authorized task executions.

mod goals;
mod meter;
mod rebuild;
mod sequences;

use super::{
    SharingDecision::*,
    SharingGoal,
    SharingInterval::{ActiveSince, Inactive, Unknown as UnknownInterval},
    SharingSample, SharingStats,
};
use crate::{
    Attempt, Binding, BindingId, Completion, CreateAttempt, DomainError::*, Execution, ExecutionId,
    Generation, InstanceEpoch, InstanceId, Session, TaskId,
};

fn sample(generation: u64, tick: u64, downloaded: u64, uploaded: u64) -> SharingSample {
    SharingSample {
        binding: Binding {
            attempt: CreateAttempt {
                execution: Execution {
                    task: TaskId::new(7).expect("task"),
                    id: ExecutionId::new(generation).expect("execution"),
                    generation: Generation::new(generation).expect("generation"),
                    session: Session {
                        instance: InstanceId::new(9).expect("instance"),
                        epoch: InstanceEpoch::new(generation).expect("session"),
                    },
                },
                number: Attempt::new(1).expect("attempt"),
            },
            id: BindingId::new(generation).expect("binding"),
        },
        monotonic_ms: tick,
        downloaded_bytes: downloaded,
        uploaded_bytes: uploaded,
    }
}

fn initial() -> SharingStats {
    SharingStats::new(sample(1, 0, 0, 0))
}

#[test]
fn only_the_verified_binding_can_advance_the_baseline() {
    let original = initial();
    let next = sample(1, 1, 1, 1);
    for component in 0..7 {
        let mut stale = next.clone();
        let attempt = &mut stale.binding.attempt;
        match component {
            0 => stale.binding.id = BindingId::new(2).expect("binding"),
            1 => attempt.number = Attempt::new(2).expect("attempt"),
            2 => attempt.execution.task = TaskId::new(2).expect("task"),
            3 => attempt.execution.id = ExecutionId::new(2).expect("execution"),
            4 => attempt.execution.generation = Generation::new(2).expect("generation"),
            5 => attempt.execution.session.instance = InstanceId::new(1).expect("instance"),
            _ => attempt.execution.session.epoch = InstanceEpoch::new(2).expect("session"),
        }
        assert_eq!(original.observe(stale, ActiveSince(0)), Err(StaleExecution));
    }
    assert_eq!(original, initial());
}

#[test]
fn an_old_reading_cannot_masquerade_as_a_reset_or_contribute_elapsed_time() {
    let latest = sample(1, 8, 12, 13);
    let stats = initial()
        .observe(latest.clone(), ActiveSince(0))
        .expect("first");
    assert_eq!(stats.observe(latest, ActiveSince(0)), Ok(stats.clone()));
    for stale in [sample(1, 5, 2, 2), sample(1, 8, 13, 14)] {
        assert_eq!(stats.observe(stale, Inactive), Err(StaleSample));
    }
    for start in [7, 9] {
        assert_eq!(
            stats.observe(sample(1, 12, 14, 15), ActiveSince(start)),
            Err(InvalidSharingHistory)
        );
    }
    assert_eq!(stats.last_sample(), &sample(1, 8, 12, 13));
    assert_eq!(stats.active_ms(), 8);
}

#[test]
fn a_counter_drop_rebases_only_that_direction_without_erasing_prior_traffic() {
    let stats = SharingStats::new(sample(1, 1, 11, 17))
        .observe(sample(1, 2, 13, 22), Inactive)
        .expect("traffic")
        .observe(sample(1, 3, 17, 3), Inactive)
        .expect("upload reset")
        .observe(sample(1, 4, 19, 5), Inactive)
        .expect("new traffic");
    assert_eq!((stats.downloaded_bytes(), stats.uploaded_bytes()), (8, 7));
    assert_eq!(stats.last_sample(), &sample(1, 4, 19, 5));
    assert!(!stats.is_complete());
    assert_eq!(stats.ratio(), None);
    let next = stats
        .observe(sample(1, 5, 2, 9), Inactive)
        .expect("download reset");
    assert_eq!((next.downloaded_bytes(), next.uploaded_bytes()), (8, 11));
}

#[test]
fn a_nonzero_restart_baseline_neither_recounts_traffic_nor_fills_a_gap() {
    let stats = initial()
        .observe(sample(1, 1, 4, 5), ActiveSince(0))
        .expect("first session");
    let baseline = sample(2, 50, 90, 100);
    let goal = SharingGoal::any(&[super::SharingCondition::UploadedBytes(6)]).expect("upload");
    for (restarted, expected) in [
        (stats.restart(baseline.clone()), Continue),
        (stats.restart_with_gap(baseline.clone()), Unknown),
    ] {
        let before = restarted.expect("restart");
        assert_eq!((before.downloaded_bytes(), before.uploaded_bytes()), (4, 5));
        assert_eq!(before.active_ms(), 1);
        assert_eq!(goal.evaluate(&before, None), expected);
        let after = before
            .observe(sample(2, 51, 90, 101), ActiveSince(50))
            .expect("one new byte");
        assert_eq!((after.downloaded_bytes(), after.uploaded_bytes()), (4, 6));
        assert_eq!(after.active_ms(), 2);
        assert_eq!(goal.evaluate(&after, None), Stop);
        assert_eq!(after.is_complete(), expected == Continue);
    }
}

#[test]
fn restart_requires_a_fresh_execution_and_session_of_the_same_task() {
    let stats = initial()
        .restart(sample(2, 0, 0, 0))
        .expect("new ownership");
    for generation in [1, 2] {
        assert_eq!(
            stats.restart(sample(generation, 1, 0, 0)),
            Err(StaleExecution)
        );
    }
    let old = stats.last_sample().binding.attempt.execution;
    for component in 0..5 {
        let mut stale = sample(3, 0, 0, 0);
        let new = &mut stale.binding.attempt.execution;
        match component {
            0 => new.task = TaskId::new(8).expect("different task"),
            1 => new.session = old.session,
            2 => new.id = old.id,
            3 => new.generation = old.generation,
            _ => stale.binding.id = stats.last_sample().binding.id,
        }
        assert_eq!(stats.restart(stale.clone()), Err(StaleExecution));
        assert_eq!(stats.restart_with_gap(stale), Err(StaleExecution));
    }
    assert_eq!(
        stats.observe(sample(1, 10, 2, 3), Inactive),
        Err(StaleExecution)
    );
}

#[test]
fn any_overflow_rejects_the_whole_sample_and_preserves_the_last_checkpoint() {
    let max = u64::MAX;
    let stats = initial()
        .observe(sample(1, max, max, max), ActiveSince(0))
        .expect("full")
        .restart(sample(2, 0, 0, 0))
        .expect("restart");
    for (next, evidence) in [
        (sample(2, 1, 1, 0), Inactive),
        (sample(2, 1, 0, 1), Inactive),
        (sample(2, 1, 0, 0), ActiveSince(0)),
    ] {
        assert_eq!(stats.observe(next, evidence), Err(CounterOverflow));
        assert_eq!(stats.last_sample(), &sample(2, 0, 0, 0));
        assert_eq!(stats.ratio(), Some((max, max)));
        assert_eq!(stats.active_ms(), max);
    }
}
