//! Carry the entire selection progress through each legal handoff.
//! The second file has a different size and a one-byte final piece.

use super::*;
use crate::{
    ConfirmedSelection, FileId, FileManifest, LayoutEntry, ManifestId,
    RetirementCompletion::{Discard, Preserve},
    Selection, SelectionProgress,
};

fn choices() -> Result<(Selection, Selection), DomainError> {
    let manifest_id = ManifestId::new(9).expect("manifest");
    let [first, second] = [11, 12].map(|n| FileId::new(n).expect("file"));
    let files = [
        LayoutEntry::Payload {
            file_id: first,
            bytes: 8,
        },
        LayoutEntry::Payload {
            file_id: second,
            bytes: 5,
        },
    ];
    let layout = FileManifest::new(manifest_id, 4, &files)?;
    let initial = Selection::new(&layout, manifest_id, &[first])?;
    let changed = initial.replace(manifest_id, initial.selection_version(), &[second])?;
    Ok((initial, changed))
}

fn readback(files: &Selection) -> Result<ConfirmedSelection<'_>, DomainError> {
    let manifest = files.manifest();
    files.confirm(
        manifest,
        files.selection_version(),
        &files.priorities(manifest)?,
    )
}

fn install(task: &Task, files: &Selection) -> Result<Task, DomainError> {
    Ok(task
        .confirm_selection(binding(task), &readback(files)?)?
        .expect("readback"))
}

fn active(files: &Selection) -> Result<Task, DomainError> {
    let task = bound();
    let pending = task.select(task.execution().task, task.control_version(), files)?;
    install(&pending, files)
}

// Exercise incomplete, wanted only and all verified as both old and new results.
fn observations(files: &Selection) -> Result<[SelectionProgress; 3], DomainError> {
    let confirmed = readback(files)?;
    let measure = |bitmap: [bool; 4]| {
        confirmed.progress(files.manifest_id(), files.selection_version(), &bitmap)
    };
    Ok([
        measure([true, false, false, true])?,
        measure([true, true, false, false])?,
        measure([true; 4])?,
    ])
}

fn inherited(task: &Task, expected: SelectionProgress) {
    assert_eq!(task.progress(), Some(expected));
    assert_eq!(task.completion(), Some(expected.completion()));
    assert_eq!(task.recorded_progress(), Some((expected, None)));
    assert_eq!(task.checkpoint_serial(), None);
    assert!(task.rechecking());
}

#[test]
fn running_and_paused_seals_rebuild_exactly_but_an_older_slot_loses_the_head_result()
-> Result<(), DomainError> {
    let (files, _) = choices()?;
    let live = active(&files)?;
    let writer = binding(&live);
    let task_id = live.execution().task;
    let selection = Some(files.selection_version());
    let samples = observations(&files)?;
    assert_eq!(
        samples,
        [
            SelectionProgress::new(Completion::Incomplete, 4, 8)?,
            SelectionProgress::new(Completion::WantedOnly, 8, 8)?,
            SelectionProgress::new(Completion::AllVerified, 8, 8)?,
        ]
    );
    let paused_history = live
        .observed_pause(writer, true)?
        .observed_pause(writer, false)?
        .pause(task_id, live.control_version())?
        .observed_pause(writer, true)?
        .rebuild_checkpoint(serial(2))?;
    for value in samples {
        let sealed = live.checkpoint(writer, files.key(), serial(1), value)?;
        let rebuilt = live.clone().rebuild_checkpoint(serial(1))?;
        assert_eq!(
            rebuilt.rebuild_selection_progress(value, selection)?,
            sealed
        );
        let held = sealed.observed_pause(writer, true)?;
        let running = held.observed_pause(writer, false)?;
        let intent = running.pause(task_id, running.control_version())?;
        let paused = intent.observed_pause(writer, true)?;
        let resumed = paused.resume(task_id, paused.control_version())?;
        for stage in [&sealed, &held, &running, &intent, &paused, &resumed] {
            assert_eq!(stage.progress(), Some(value));
            assert_eq!(stage.recorded_progress(), Some((value, selection)));
        }
        for next in samples {
            let head = paused.checkpoint(writer, files.key(), serial(2), next)?;
            assert_eq!(
                paused_history
                    .clone()
                    .rebuild_selection_progress(next, selection)?,
                head
            );
            assert_eq!(head.progress(), Some(next));
            assert_eq!(head.control_version(), paused.control_version());
            assert_eq!(head.revision().get(), paused.revision().get() + 1);
            let restart =
                |slot| head.restart(writer, files.key(), replacement(&head), serial(slot));
            inherited(&restart(2)?, next);
            let fallback = restart(1)?;
            assert!(fallback.rechecking());
            assert_eq!(fallback.recorded_progress(), None);
            assert_eq!(fallback.progress(), None);
        }
    }
    Ok(())
}

#[test]
fn a_refusal_restores_local_bytes_but_an_explicit_queued_choice_clears_inherited_bytes()
-> Result<(), DomainError> {
    let (files, change) = choices()?;
    let live = active(&files)?;
    let task_id = live.execution().task;
    let writer = binding(&live);
    let attempt = replacement(&live);
    for value in observations(&files)? {
        let sealed = live.checkpoint(writer, files.key(), serial(1), value)?;
        let pending = sealed.select(task_id, sealed.control_version(), &change)?;
        let interrupted = pending.restart_after_exit(writer, files.key(), attempt)?;
        assert_eq!(interrupted.recorded_progress(), None);
        let accepted = install(&pending, &change)?;
        for task in [&pending, &accepted] {
            assert_eq!(task.progress(), None);
            assert_eq!(task.recorded_progress(), sealed.recorded_progress());
            assert_eq!(
                task.retire(attempt.execution, Preserve)?
                    .recorded_progress(),
                None
            );
        }
        let refused = pending
            .reject_selection(writer, change.key())?
            .expect("refusal");
        assert_eq!(refused.progress(), Some(value));
        assert_eq!(refused.recorded_progress(), sealed.recorded_progress());
        let ready = refused.retire(attempt.execution, Preserve)?;
        inherited(&ready, value);
        let explicit = Selection::new(change.manifest(), change.manifest_id(), change.files())?;
        assert_eq!(files.key(), explicit.key());
        let queued = ready.select(task_id, ready.control_version(), &explicit)?;
        assert_eq!(queued.recorded_progress(), None);
        assert_eq!(queued.progress(), None);
        let short = readback(&change)?.progress(
            change.manifest_id(),
            change.selection_version(),
            &[false, false, false, true],
        )?;
        assert_eq!(short, SelectionProgress::new(Completion::Incomplete, 1, 5)?);
        let replaced = accepted.checkpoint(writer, change.key(), serial(2), short)?;
        assert_eq!(replaced.progress(), Some(short));
        assert_eq!(
            replaced.recorded_progress(),
            Some((short, Some(change.selection_version())))
        );
    }
    Ok(())
}

#[test]
fn only_an_uncontradicted_inheritance_survives_interruption_until_the_new_seal()
-> Result<(), DomainError> {
    let (files, _) = choices()?;
    let live = active(&files)?;
    let source = binding(&live);
    let attempt = replacement(&live);
    let mut third = attempt;
    third.execution.id = ExecutionId::new(100).expect("third writer");
    third.execution.generation = Generation::new(3).expect("third generation");
    third.execution.session.epoch = InstanceEpoch::new(6).expect("fresh session");
    let samples = observations(&files)?;
    let unknown = live.clone().rebuild_checkpoint(serial(1))?;
    for value in samples {
        let sealed = live.checkpoint(source, files.key(), serial(1), value)?;
        let ready = sealed.retire(attempt.execution, Preserve)?;
        inherited(&ready, value);
        let unsealed = sealed.retire(attempt.execution, Discard)?;
        assert_eq!(unsealed.recorded_progress(), None);
        let restart = sealed.restart(source, files.key(), attempt, serial(1))?;
        let inherited_restart = unknown.restart(source, files.key(), attempt, serial(1))?;
        assert_eq!(
            inherited_restart.rebuild_selection_progress(value, None)?,
            restart
        );
        let inherited_default = unknown.retire(attempt.execution, Preserve)?;
        assert_eq!(
            inherited_default.rebuild_selection_progress(value, None)?,
            ready
        );
        let lost = restart.mark_uncertain(attempt)?;
        inherited(&lost.restart_after_exit(source, files.key(), third)?, value);
        for grant in [restart, ready.dispatch(attempt)?] {
            let writer = binding(&grant);
            let lost = grant.mark_uncertain(attempt)?;
            let bound = grant.bind(writer)?.0;
            let waiting = bound.observed_pause(writer, true)?;
            let checking = install(&waiting, &files)?;
            inherited(&grant, value);
            for stage in [&lost, &bound, &waiting, &checking] {
                inherited(stage, value);
                let carried = stage.retire(third.execution, Preserve)?;
                inherited(&carried, value);
                let discarded = stage.retire(third.execution, Discard)?;
                assert_eq!(discarded.recorded_progress(), None);
            }
            let refused = waiting
                .reject_selection(writer, files.key())?
                .expect("refusal");
            assert_eq!(refused.recorded_progress(), None);
            for progress in samples {
                let finished = checking.checkpoint(writer, files.key(), serial(1), progress)?;
                assert_eq!(finished.progress(), Some(progress));
                assert_eq!(finished.checkpoint_serial(), Some(serial(1)));
                assert!(!finished.rechecking());
                assert_eq!(finished.control_version(), checking.control_version());
                assert_eq!(finished.revision().get(), checking.revision().get() + 1);
            }
        }
    }
    Ok(())
}
