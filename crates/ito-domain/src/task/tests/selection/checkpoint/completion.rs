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
        task.clone().rebuild_completion(AllVerified, Some(version)),
        invalid
    );
    let legacy = task.rebuild_checkpoint(serial(1))?;
    assert_eq!(legacy.completion(), None);
    assert_eq!(legacy.recorded_completion(), None);
    assert_eq!(
        legacy.clone().rebuild_completion(AllVerified, None),
        invalid
    );
    assert_eq!(
        legacy
            .clone()
            .rebuild_completion(AllVerified, Some(version.next()?)),
        invalid
    );
    let current = legacy.rebuild_completion(AllVerified, Some(version))?;
    assert_eq!(current, saved());
    assert_eq!(
        current.rebuild_completion(Incomplete, Some(version)),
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
        assert_eq!(legacy.completion(), None);
        assert_eq!(current.recorded_completion(), Some((AllVerified, None)));
        assert_eq!(current.completion(), Some(AllVerified));
        assert_eq!(
            legacy
                .clone()
                .rebuild_completion(AllVerified, Some(choice().selection_version())),
            Err(DomainError::InvalidSelection)
        );
        assert_eq!(legacy.rebuild_completion(AllVerified, None)?, current);
    }
    Ok(())
}

#[test]
fn an_interrupted_recheck_preserves_only_an_uncontradicted_seal() -> Result<(), DomainError> {
    let sent = restarted();
    let writer = binding(&sent);
    let waiting = sent.bind(writer)?.0.observed_pause(writer, true)?;
    let active = confirmed(&waiting, writer);
    let mut next = sent.execution();
    next.id = ExecutionId::new(100).expect("third");
    next.generation = Generation::new(3).expect("next");
    next.session.epoch = InstanceEpoch::new(6).expect("new session");
    assert_eq!(waiting.retire(next, Preserve)?.completion(), None);
    assert_eq!(
        active.retire(next, Preserve)?.completion(),
        Some(AllVerified)
    );
    assert_eq!(active.retire(next, Discard)?.completion(), None);
    let sealed = active.checkpoint(writer, choice().key(), serial(1), Incomplete)?;
    assert_eq!(sealed.completion(), Some(Incomplete));
    assert!(!sealed.rechecking());
    assert_eq!(
        sealed.retire(next, Preserve)?.completion(),
        Some(Incomplete)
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
        assert_eq!(stage.completion(), Some(AllVerified));
        assert_eq!(stage.recorded_completion(), task.recorded_completion());
    }
    Ok(())
}
