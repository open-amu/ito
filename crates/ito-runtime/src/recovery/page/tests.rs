//! No step may start if its failure would displace an earlier owner's evidence.

use super::{Failures, WorkerError};
use crate::scheduler::{Capacity, Limits, Scheduler};

#[test]
fn a_success_reuses_the_prepaid_slot_and_a_full_list_stops_before_the_next_call() {
    let scheduler = Scheduler::new(
        Limits::new(
            Capacity {
                messages: 2,
                bytes: 4096,
            },
            Capacity {
                messages: 1,
                bytes: 2048,
            },
            1,
        )
        .expect("limits"),
    );
    // The permit includes the first error, with room to charge one more.
    let mut permit = scheduler
        .urgent(4096 - size_of::<WorkerError>())
        .expect("page");
    let mut failures = Failures {
        permit: &mut permit,
        errors: Vec::new(),
    };
    let first = WorkerError::UnmatchedEvidence;
    let second = WorkerError::UnmatchedReply;
    assert_eq!(failures.run(|| Err::<(), _>(first)), Ok(None));
    assert_eq!(failures.run(|| Ok(42)), Ok(Some(42)));
    assert_eq!(scheduler.usage().expect("charged").bytes, 4096);
    assert_eq!(failures.run(|| Err::<(), _>(second)), Ok(None));
    assert_eq!(
        failures.run::<()>(|| panic!("no room for another action key")),
        Err(vec![first, second])
    );
    drop(permit);
    assert_eq!(scheduler.usage(), Ok(Capacity::default()));
}
