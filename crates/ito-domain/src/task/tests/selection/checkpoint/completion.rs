//! The last result survives command changes and handoffs only while its
//! sealed selection still applies. It cannot complete a replacement scan.

use super::*;
use crate::Completion::{AllVerified, Incomplete};
use crate::RetirementCompletion::{Discard, Preserve};

#[test]
fn a_local_result_requires_a_seal_and_exactly_one_selection_version() -> Result<(), DomainError> {
    let task = paused();
    let version = choice().selection_version();
    let invalid = Err(DomainError::InvalidSelection);
    assert_eq!(
        task.clone()
            .rebuild_selection_progress(progress(AllVerified), Some(version)),
        invalid
    );
    let legacy = task.rebuild_checkpoint(serial(1))?;
    assert_eq!(legacy.progress(), None);
    assert_eq!(legacy.recorded_progress(), None);
    assert_eq!(
        legacy
            .clone()
            .rebuild_selection_progress(progress(AllVerified), None),
        invalid
    );
    assert_eq!(
        legacy
            .clone()
            .rebuild_selection_progress(progress(AllVerified), Some(version.next()?)),
        invalid
    );
    let current = legacy.rebuild_selection_progress(progress(AllVerified), Some(version))?;
    assert_eq!(current, saved());
    assert_eq!(
        current.rebuild_selection_progress(progress(Incomplete), Some(version)),
        invalid
    );
    Ok(())
}

#[test]
fn a_handoff_never_invents_a_result_or_reuses_local_versions() -> Result<(), DomainError> {
    let unknown = paused().rebuild_checkpoint(serial(1))?;
    let known = saved();
    let restart =
        |task: &Task| task.restart(binding(task), choice().key(), replacement(task), serial(1));
    let retire = |task: &Task| task.retire(replacement(task).execution, Preserve);
    for (legacy, current) in [
        (restart(&unknown)?, restart(&known)?),
        (retire(&unknown)?, retire(&known)?),
    ] {
        assert_eq!(legacy.progress(), None);
        assert_eq!(
            current.recorded_progress(),
            Some((progress(AllVerified), None))
        );
        assert_eq!(current.progress(), Some(progress(AllVerified)));
        assert_eq!(
            legacy.clone().rebuild_selection_progress(
                progress(AllVerified),
                Some(choice().selection_version())
            ),
            Err(DomainError::InvalidSelection)
        );
        assert_eq!(
            legacy.rebuild_selection_progress(progress(AllVerified), None)?,
            current
        );
    }
    Ok(())
}

#[test]
fn an_interrupted_recheck_preserves_only_an_uncontradicted_seal() -> Result<(), DomainError> {
    let sent = restarted();
    let writer = binding(&sent);
    let lost = sent.mark_uncertain(writer.attempt)?;
    let bound = sent.bind(writer)?.0;
    let waiting = bound.observed_pause(writer, true)?;
    let active = confirmed(&waiting, writer);
    let mut next = sent.execution();
    next.id = ExecutionId::new(100).expect("third");
    next.generation = Generation::new(3).expect("next");
    next.session.epoch = InstanceEpoch::new(6).expect("new session");
    for prior in [&lost, &bound, &waiting, &active] {
        let retired = prior.retire(next, Preserve)?;
        assert_eq!(retired.progress(), Some(progress(AllVerified)));
        assert_eq!(retired.control_version(), prior.control_version());
        assert_eq!(retired.revision().get(), prior.revision().get() + 1);
        assert_eq!(retired.checkpoint_serial(), None);
        assert_eq!(retired.confirmed_selection(), None);
        assert!(retired.rechecking() && retired.writers().is_empty());
        assert_eq!(prior.retire(next, Discard)?.recorded_progress(), None);
    }
    let sealed = active.checkpoint(writer, choice().key(), serial(1), progress(Incomplete))?;
    assert_eq!(sealed.progress(), Some(progress(Incomplete)));
    assert!(!sealed.rechecking());
    assert_eq!(
        sealed.retire(next, Preserve)?.progress(),
        Some(progress(Incomplete))
    );
    Ok(())
}

#[test]
fn changing_intent_does_not_publish_or_forget_the_result() -> Result<(), DomainError> {
    let task = saved();
    let id = task.execution().task;
    let running = task.resume(id, task.control_version())?;
    let paused = running.pause(id, running.control_version())?;
    let removed = paused.remove(id, paused.control_version())?.0;
    for stage in [running, paused, removed] {
        assert_eq!(stage.progress(), Some(progress(AllVerified)));
        assert_eq!(stage.recorded_progress(), task.recorded_progress());
    }
    Ok(())
}
