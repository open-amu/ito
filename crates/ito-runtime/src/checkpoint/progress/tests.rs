//! A lost response cannot tell the worker whether its final seal
//! committed. Only a reread can distinguish the two retirement paths.

use super::*;
use ito_domain::{
    Attempt, BindingId, CreateAttempt, Execution, ExecutionId, Generation, InstanceEpoch,
    InstanceId,
    RetirementCompletion::{Discard, Preserve},
    Session, TaskId,
};

fn replacement() -> Binding {
    Binding {
        attempt: CreateAttempt {
            execution: Execution {
                task: TaskId::new(1).expect("task"),
                id: ExecutionId::new(2).expect("execution"),
                generation: Generation::new(2).expect("generation"),
                session: Session {
                    instance: InstanceId::new(3).expect("instance"),
                    epoch: InstanceEpoch::new(4).expect("session"),
                },
            },
            number: Attempt::new(1).expect("attempt"),
        },
        id: BindingId::new(5).expect("replacement"),
    }
}

#[test]
fn a_lost_seal_reply_discards_a_contradicted_inheritance_only_while_recheck_is_pending() {
    let writer = replacement();
    let now = Duration::ZERO;
    let mut scan = Measurement::new(writer, now);
    assert_eq!(scan.retirement(writer, true), Preserve);
    assert_eq!(
        scan.record(
            writer,
            now,
            now,
            4,
            Ok(Turn::Page {
                checked_bytes: 4,
                allowance: 0,
                page: RecheckPage {
                    next: 1,
                    missing_bytes: 4,
                    stop: RecheckStop::Turn,
                },
            })
        ),
        Ok(false)
    );
    let lost = WorkerError::Storage(StoreFailure::OutcomeUnknown);
    assert_eq!(
        scan.record(writer, now, now, 4, Err(lost.clone())),
        Err(lost)
    );
    // The same worker still reports Blocked in either case. The current
    // task distinguishes an uncommitted seal from one that replaced it.
    assert!(matches!(
        scan.snapshot(now).phase,
        RecheckState::Blocked { .. }
    ));
    assert_eq!(scan.retirement(writer, true), Discard);
    assert_eq!(scan.retirement(writer, false), Preserve);
}

#[test]
fn a_refused_recheck_drops_the_old_result_only_on_the_contradicted_writer() {
    let writer = replacement();
    let now = Duration::ZERO;
    let mut scan = Measurement::new(writer, now);
    let failed = WorkerError::MetainfoUnconfirmed(writer.attempt.execution.task);
    assert_eq!(
        scan.record(writer, now, now, 4, Err(failed.clone())),
        Err(failed)
    );
    assert_eq!(scan.retirement(writer, true), Discard);
    let other = Binding {
        id: BindingId::new(6).expect("other binding"),
        ..writer
    };
    assert_eq!(scan.retirement(other, true), Preserve);
    assert_eq!(
        scan.record(writer, now, now, 4, Ok(Turn::Complete)),
        Ok(true)
    );
    assert_eq!(scan.retirement(writer, false), Preserve);
}

#[test]
fn a_settled_prefix_breaks_a_repeated_block_and_disproves_inheritance_before_retry() {
    let writer = replacement();
    let now = Duration::ZERO;
    let mut scan = Measurement::new(writer, now);
    let cause = StoreFailure::Unavailable;
    let failed = Err(WorkerError::Storage(cause));
    let page = |checked_bytes, missing_bytes, next| {
        Ok(Turn::Page {
            checked_bytes,
            allowance: 4,
            page: RecheckPage {
                next,
                missing_bytes,
                stop: RecheckStop::Refused(cause),
            },
        })
    };
    assert_eq!(scan.record(writer, now, now, 16, page(4, 4, 1)), failed);
    assert_eq!(scan.retirement(writer, true), Preserve);
    let later = Duration::from_secs(1);
    assert_eq!(scan.record(writer, now, later, 16, page(0, 0, 1)), failed);
    assert_eq!(scan.snapshot(later).blocked_for(), Some(later));
    assert_eq!(scan.record(writer, now, later, 16, page(8, 4, 3)), failed);
    assert_eq!(scan.snapshot(later).blocked_for(), Some(Duration::ZERO));
    assert_eq!(scan.snapshot(later).checked_bytes, 12);
    assert_eq!(scan.retirement(writer, true), Discard);
}
