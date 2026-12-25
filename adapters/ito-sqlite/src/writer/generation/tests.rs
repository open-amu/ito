//! Change the generation on entry, even for a write that never commits.
//! Barriers place observations inside the interval without relying on time.

use super::*;
use crate::{Result, StoreError};
use std::{sync::mpsc, thread};

#[test]
fn no_completion_can_restore_a_previous_idle_generation() {
    let generation = Generation::default();
    for result in [
        Ok(()),
        Err(StoreError::Busy),
        Err(StoreError::OutcomeUnknown),
    ] {
        let prior = generation.idle().expect("idle");
        thread::scope(|scope| {
            let (entered, wait) = mpsc::sync_channel(0);
            let (allow, resume) = mpsc::sync_channel(0);
            let worker = &generation;
            let expected = result.is_ok();
            let job = scope.spawn(move || {
                worker.run(|| {
                    entered.send(()).expect("reader");
                    resume.recv().expect("resume");
                    result
                })
            });
            wait.recv().expect("worker");
            assert_eq!(generation.idle(), None);
            allow.send(()).expect("worker");
            let answer: Result<()> = job.join().expect("reply");
            assert_eq!(answer.is_ok(), expected);
        });
        assert!(generation.idle().is_some_and(|next| next > prior));
    }
}

#[test]
fn exhausted_generations_never_alias_an_old_decision_or_prevent_work() {
    let generation = Generation(AtomicU64::new(u64::MAX - 1));
    assert_eq!(generation.idle(), Some(u64::MAX - 1));
    for _ in 0..2 {
        assert_eq!(generation.run(|| (generation.idle(), 7)), (None, 7));
        assert_eq!(generation.idle(), None);
    }
}
