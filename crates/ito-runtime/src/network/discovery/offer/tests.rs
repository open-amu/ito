//! A competing control turn can end after the tracker has returned its
//! batch. Only contention before the first driver call permits a retry.

use super::*;
use crate::scheduler::{Capacity, Scheduler};
use ito_domain::{
    Attempt, Binding, BindingId, CreateAttempt, Execution, ExecutionId, Generation, InstanceEpoch,
    InstanceId, Session, TaskId,
};
use std::{
    cell::Cell,
    sync::atomic::{AtomicU64, Ordering},
};

#[derive(Default)]
struct Clock(AtomicU64);

impl MonotonicClock for Clock {
    fn elapsed(&self) -> Duration {
        Duration::from_millis(self.0.load(Ordering::Relaxed))
    }
}

fn binding() -> Binding {
    Binding {
        attempt: CreateAttempt {
            execution: Execution {
                task: TaskId::new(1).expect("task"),
                id: ExecutionId::new(2).expect("execution"),
                generation: Generation::FIRST,
                session: Session {
                    instance: InstanceId::new(3).expect("instance"),
                    epoch: InstanceEpoch::new(4).expect("instance epoch"),
                },
            },
            number: Attempt::new(1).expect("attempt"),
        },
        id: BindingId::new(5).expect("binding"),
    }
}

#[test]
fn a_competing_turn_ending_after_the_reply_still_allows_one_offer() {
    let scheduler = Scheduler::default();
    let binding = binding();
    let mut competing = scheduler.urgent(1).expect("control");
    let mut held = Some(competing.binding_turn(binding).expect("hold"));
    let mut discovery = scheduler.ordinary(1).expect("discovery");
    let calls = Cell::new(0);
    let mut turns = 0;
    let result = offer(
        &Clock::default(),
        || false,
        |connect| {
            turns += 1;
            let turn = discovery.binding_turn(binding);
            // End the competing turn exactly after the first acquisition.
            drop(held.take());
            let mut turn = turn?;
            let _driver = turn
                .permit()
                .driver_turn(binding.attempt.execution.session.instance)?;
            connect()?;
            Ok(())
        },
        || {
            calls.set(calls.get() + 1);
            Ok(())
        },
    );
    assert_eq!(result, Ok(()));
    assert_eq!(turns, 2);
    assert_eq!(calls.get(), 1);
    drop(held);
    drop(competing);
    drop(discovery);
    assert_eq!(scheduler.usage(), Ok(Capacity::default()));
}

#[test]
fn a_busy_recheck_after_the_call_does_not_repeat_the_offer() {
    let mut turns = 0;
    let calls = Cell::new(0);
    let result = offer(
        &Clock::default(),
        || false,
        |connect| {
            turns += 1;
            connect()?;
            Err(StoreFailure::Busy.into())
        },
        || {
            calls.set(calls.get() + 1);
            Ok(())
        },
    );
    assert_eq!(result, Err(StoreFailure::Busy.into()));
    assert_eq!(turns, 1);
    assert_eq!(calls.get(), 1);
}

#[test]
fn continuous_contention_stops_at_the_first_of_the_attempt_or_time_limits() {
    for (elapsed, expected_turns) in [(0, 4), (10, 1)] {
        let clock = Clock::default();
        let mut turns = 0;
        let result = offer(
            &clock,
            || false,
            |_| {
                turns += 1;
                clock.0.store(elapsed, Ordering::Relaxed);
                Err(StoreFailure::Busy.into())
            },
            || panic!("no driver grant"),
        );
        assert_eq!(result, Err(StoreFailure::Busy.into()));
        assert_eq!(turns, expected_turns);
    }
}

#[test]
fn cancellation_during_contention_or_final_authorization_prevents_the_offer() {
    for busy in [true, false] {
        let cancelled = Cell::new(false);
        let mut turns = 0;
        let result = offer(
            &Clock::default(),
            || cancelled.get(),
            |connect| {
                turns += 1;
                cancelled.set(true);
                if busy {
                    return Err(StoreFailure::Busy.into());
                }
                connect()?;
                Ok(())
            },
            || panic!("retired"),
        );
        assert_eq!(result, Err(TrackerError::Cancelled.into()));
        assert_eq!(turns, 1);
    }
}

#[test]
fn a_stale_route_or_a_shutdown_ends_the_next_turn_without_delivery() {
    for refusal in [StoreFailure::StalePlan, StoreFailure::Closed] {
        let mut turns = 0;
        let result = offer(
            &Clock::default(),
            || false,
            |_| {
                turns += 1;
                if turns == 1 {
                    return Err(StoreFailure::Busy.into());
                }
                Err(refusal.into())
            },
            || panic!("no current authority"),
        );
        assert_eq!(result, Err(refusal.into()));
        assert_eq!(turns, 2);
    }
}
