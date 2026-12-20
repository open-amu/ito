//! Uniqueness, membership and pause evidence use the complete writer lifetime.
//! Discovery order cannot change the resulting snapshot or stop obligations.

use alloc::vec::Vec;

use super::{binding, new_task};
use crate::{
    Attempt, Binding, BindingId, ControlEffect, CreateAttempt, CreateOutcome, Creation,
    NonExecution, NonExecutionProof, Task, TransitionError,
};
use TransitionError::{NotReady, UnexpectedAttempt};

fn successor() -> (Task, Binding, Binding) {
    let task = new_task();
    let previous = binding(&task);
    let current = Binding {
        id: BindingId::new(11).expect("current writer"),
        attempt: CreateAttempt {
            number: Attempt::new(3).expect("retry"),
            ..previous.attempt
        },
    };
    let sent = task
        .dispatch(previous.attempt)
        .expect("dispatch")
        .mark_uncertain(previous.attempt)
        .expect("unknown")
        .confirm_non_execution(NonExecution {
            attempt: previous.attempt,
            proof: NonExecutionProof::CompleteInventory,
        })
        .expect("verified absence")
        .dispatch(current.attempt)
        .expect("new delivery");
    (sent, previous, current)
}

fn conflict(task: &Task, other: Binding) -> Task {
    task.compare_create_outcome(other.attempt, CreateOutcome::Bound(other.id))
        .expect("same attempt")
        .expect("new conflict")
        .0
}

#[test]
fn historical_and_current_writers_cannot_alias_each_other_in_either_order() {
    let (sent, previous, current) = successor();
    assert!(sent.writers().is_empty());
    assert!(!sent.writers().all_paused());
    let alias = Binding {
        id: previous.id,
        ..current
    };
    let older = sent
        .historical_writer(previous)
        .expect("valid")
        .expect("new");
    assert_eq!(
        older.creation(),
        Creation::Dispatching(current.attempt.number)
    );
    assert_eq!(older.bind(alias), Err(UnexpectedAttempt));
    assert_eq!(older.historical_writer(previous), Ok(None));
    let bound = sent.bind(current).expect("current").0;
    let bad_history = Binding {
        id: current.id,
        ..previous
    };
    assert_eq!(bound.historical_writer(bad_history), Err(UnexpectedAttempt));
    let combined = older.bind(current).expect("current").0;
    assert_eq!(
        bound.historical_writer(previous),
        Ok(Some(combined.clone()))
    );
    assert_eq!(
        combined.compare_create_outcome(current.attempt, CreateOutcome::Bound(previous.id)),
        Err(UnexpectedAttempt)
    );
    assert_eq!(combined.writers().len(), 2);
    assert!(!combined.writers().contains(alias));
    assert!(!combined.writers().contains(bad_history));
    assert_eq!(combined.writers().binding_paused(alias), None);
    assert_eq!(combined.writers().binding_paused(bad_history), None);
    assert_eq!(combined.observed_pause(alias, true), Err(NotReady));
    assert_eq!(
        combined.rebuild_progress(0, 2, &[previous, alias], false),
        Err(UnexpectedAttempt)
    );
}

#[test]
fn all_membership_queries_agree_after_multiple_out_of_order_discoveries() {
    let (sent, previous, current) = successor();
    let other = Binding {
        id: BindingId::new(13).expect("other"),
        ..current
    };
    let latest = Binding {
        id: BindingId::new(9).expect("late"),
        ..current
    };
    let older = Binding {
        id: BindingId::new(5).expect("older"),
        ..previous
    };
    let bound = sent.bind(current).expect("bound").0;
    let first = conflict(&bound, other);
    let extended = conflict(&first, latest);
    assert_eq!(first.creation(), extended.creation());
    assert_eq!(first.writers().quarantined(), &[current.id, other.id]);
    assert!(bound.writers().quarantined().is_empty());
    let task = extended
        .historical_writer(previous)
        .expect("older")
        .expect("new")
        .historical_writer(older)
        .expect("oldest")
        .expect("new");
    assert_eq!(task.writers().historical(), &[older, previous]);
    assert_eq!(
        task.writers().quarantined(),
        &[latest.id, current.id, other.id]
    );
    let writers = [latest, current, other, older, previous];
    assert_eq!(task.writers().bindings().collect::<Vec<_>>(), writers);
    assert_eq!(task.writers().len(), writers.len());
    for writer in writers {
        assert!(task.writers().contains(writer));
        assert_eq!(task.writers().binding_paused(writer), Some(false));
        assert_eq!(task.binding_action(writer), None);
    }
    let alias = Binding {
        id: latest.id,
        ..previous
    };
    assert_eq!(task.historical_writer(alias), Err(UnexpectedAttempt));
    assert_eq!(
        task.compare_create_outcome(current.attempt, CreateOutcome::Bound(latest.id)),
        Ok(None)
    );
}

#[test]
fn a_new_discovery_breaks_aggregate_pause_and_a_survey_replaces_hidden_observations() {
    let (sent, old, current) = successor();
    let paused = sent
        .pause(sent.execution().task, sent.control_version())
        .expect("pause");
    let known = paused
        .bind(current)
        .expect("bound")
        .0
        .observed_pause(current, true)
        .expect("paused");
    assert!(known.writers().all_paused());
    let combined = known.historical_writer(old).expect("history").expect("new");
    assert!(!combined.writers().all_paused());
    assert_eq!(combined.binding_action(old), Some(ControlEffect::Pause));
    let all = combined
        .observed_pause(old, true)
        .expect("historical writer paused");
    assert!(all.writers().all_paused());
    let held = all.freeze_after_restore().expect("inherited");
    assert!(!held.writers().all_paused());
    for writer in [old, current] {
        assert!(held.writers().contains(writer));
        assert_eq!(held.writers().binding_paused(writer), None);
        assert_eq!(held.binding_action(writer), None);
    }
    assert_eq!(held.verify_restore(&[old, old]), Err(UnexpectedAttempt));
    let verified = held.verify_restore(&[old]).expect("authoritative survey");
    assert!(verified.is_frozen());
    assert!(!verified.frozen_after_restore());
    assert!(!verified.writers().all_paused());
    assert_eq!(verified.writers().binding_paused(old), Some(true));
    assert_eq!(verified.writers().binding_paused(current), Some(false));
    assert_eq!(verified.binding_action(current), Some(ControlEffect::Pause));
    assert_eq!(verified.verify_restore(&[]), Err(NotReady));
}

#[test]
fn rebuilding_pause_observations_counts_each_lifetime_until_a_survey_replaces_them() {
    let (sent, previous, current) = successor();
    let combined = sent
        .bind(current)
        .expect("bind")
        .0
        .historical_writer(previous)
        .expect("historical")
        .expect("writer");
    let writers = [previous, current];
    for (changes, paused) in [(0, &writers[..]), (1, &writers[..]), (2, &writers[..1])] {
        assert_eq!(
            combined.clone().rebuild_progress(0, changes, paused, false),
            Err(NotReady)
        );
    }
    let paused = combined
        .observed_pause(current, true)
        .expect("first")
        .observed_pause(previous, true)
        .expect("second");
    assert_eq!(
        combined.clone().rebuild_progress(0, 2, &writers, false),
        Ok(paused.clone())
    );
    let resumed = paused.observed_pause(current, false).expect("one resume");
    assert_eq!(
        combined
            .clone()
            .rebuild_progress(0, 3, &writers[..1], false),
        Ok(resumed)
    );
    let surveyed = combined
        .freeze_after_restore()
        .expect("hold")
        .verify_restore(&writers)
        .expect("survey");
    assert_eq!(
        combined.rebuild_progress(1, 0, &writers, false),
        Ok(surveyed)
    );
}
