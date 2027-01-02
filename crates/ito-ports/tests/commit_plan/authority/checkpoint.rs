//! Flushing the current picker never grants another writer. Only a sealed
//! observation and a new session of the same instance can propose a handoff.

use super::{check, snapshot, writer};
use ito_domain::{
    Attempt, Binding, BindingId, CheckpointSerial, Completion, Desired, DomainError, ExecutionId,
    FileId, FileManifest, Generation, InstanceEpoch, InstanceId, LayoutEntry, ManifestId,
    RetirementCompletion, Selection, SelectionStatus, SharingSample, SharingStats, Task, TaskId,
};
use ito_ports::{
    checkpoint::{Capture, Checkpoint, DriverFormat, MAX_PIECES, MeterBaseline},
    store::{Claim, CommitPlan, StoreFailure, Write, WriteAuthority},
};

fn choice(pieces: usize) -> Selection {
    let manifest_id = ManifestId::new(7).expect("manifest");
    let file_id = FileId::new(8).expect("file");
    let layout = [LayoutEntry::Payload {
        file_id,
        bytes: pieces as u64 * 8,
    }];
    let manifest = FileManifest::new(manifest_id, 8, &layout).expect("layout");
    Selection::new(&manifest, manifest_id, &[file_id]).expect("choice")
}

fn observation(binding: Binding, pieces: usize) -> (Capture, SharingStats) {
    let capture = Capture {
        format: DriverFormat::new("fixture/1").expect("driver format"),
        verified: vec![true; pieces],
        downloaded_bytes: 8,
        uploaded_bytes: 0,
        active_ms: 0,
        needs_recheck: false,
    };
    let stats = SharingStats::new(SharingSample {
        binding,
        monotonic_ms: 2,
        downloaded_bytes: 8,
        uploaded_bytes: 0,
    });
    (capture, stats)
}

fn sealed(binding: Binding, serial: u64) -> Checkpoint {
    seal_choice(binding, serial, choice(1), &[true])
}

fn seal_choice(binding: Binding, serial: u64, choice: Selection, verified: &[bool]) -> Checkpoint {
    let (mut capture, stats) = observation(binding, verified.len());
    capture.verified.copy_from_slice(verified);
    Checkpoint::new(
        CheckpointSerial::new(serial).expect("serial"),
        binding,
        choice,
        capture,
        MeterBaseline::Open(stats),
    )
    .expect("coherent capture")
}

fn selected() -> Result<(Task, Binding), DomainError> {
    let task = snapshot(5);
    let binding = writer(&task);
    let bound = task.dispatch(binding.attempt)?.bind(binding)?.0;
    let files = choice(1);
    let pending = bound.select(bound.execution().task, bound.control_version(), &files)?;
    let proof = files.confirm(files.manifest(), files.selection_version(), &[true])?;
    let confirmed =
        CommitPlan::selection_confirmed(&pending, binding, &proof)?.expect("first confirmation");
    Ok((confirmed.next().clone(), binding))
}

#[test]
fn every_wanted_piece_including_the_shared_boundary_counts() -> Result<(), DomainError> {
    let binding = writer(&snapshot(5));
    let id = ManifestId::new(7).expect("manifest");
    let first = FileId::new(8).expect("file");
    let other = FileId::new(9).expect("other");
    let manifest = FileManifest::new(
        id,
        8,
        &[
            LayoutEntry::Payload {
                file_id: first,
                bytes: 9,
            },
            LayoutEntry::Payload {
                file_id: other,
                bytes: 15,
            },
        ],
    )?;
    let choice = Selection::new(&manifest, id, &[first])?;
    for (verified, expected) in [
        ([true, false, true], Completion::Incomplete),
        ([true, true, false], Completion::WantedOnly),
        ([true; 3], Completion::AllVerified),
    ] {
        let seal = seal_choice(binding, 1, choice.clone(), &verified);
        assert_eq!(seal.completion()?, expected);
    }
    Ok(())
}

#[test]
fn projection_hides_a_superseded_seal_until_the_request_is_declined() -> Result<(), DomainError> {
    use core::num::NonZeroU64;
    use ito_ports::watch::Projection;

    let (task, binding) = selected()?;
    let files = choice(1);
    let save = CommitPlan::checkpoint(&task, sealed(binding, 1))?;
    let saved = save.next();
    let change = files.for_recheck(files.key())?;
    let open = saved.select(saved.execution().task, saved.control_version(), &change)?;
    let refused = open
        .reject_selection(binding, change.key())?
        .expect("reply");
    let complete = Some(Completion::AllVerified);
    for (task, expected) in [
        (&task, None),
        (saved, complete),
        (&open, None),
        (&refused, complete),
    ] {
        let projection = Projection::from_task(task, NonZeroU64::MIN);
        assert_eq!(projection.progress, task.progress());
        assert_eq!(projection.completion(), expected);
    }
    Ok(())
}

#[test]
fn a_different_driver_format_prevents_an_otherwise_identical_capture_replay() {
    let binding = writer(&snapshot(5));
    let first = sealed(binding, 1);
    let (mut capture, _) = observation(binding, 1);
    assert_eq!(&capture.format, first.format());
    assert!(first.matches(first.selection(), &capture));
    capture.format = DriverFormat::new("fixture/2").expect("new format");
    assert!(!first.matches(first.selection(), &capture));
}

#[test]
fn a_picker_must_match_its_writer_baseline_and_manifest_exactly() {
    let binding = writer(&snapshot(5));
    let elsewhere = writer(&snapshot(6));
    let serial = CheckpointSerial::new(1).expect("serial");
    let (capture, stats) = observation(binding, 1);
    let save = |writer, files, capture| {
        Checkpoint::new(
            serial,
            writer,
            files,
            capture,
            MeterBaseline::Open(stats.clone()),
        )
    };
    let invalid = Err(StoreFailure::InvalidPlan);
    assert_eq!(save(elsewhere, choice(1), capture.clone()), invalid);
    assert_eq!(save(binding, choice(2), capture.clone()), invalid);
    let inconsistent = Capture {
        downloaded_bytes: 7,
        ..capture.clone()
    };
    assert_eq!(save(binding, choice(1), inconsistent), invalid);
    let suspect = Capture {
        needs_recheck: true,
        ..capture
    };
    assert_eq!(save(binding, choice(1), suspect), invalid);
    for n in [MAX_PIECES, MAX_PIECES + 1] {
        let (sample, _) = observation(binding, n);
        let result = save(binding, choice(n), sample);
        if n == MAX_PIECES {
            assert_eq!(result.expect("exact limit").verified().len(), n);
        } else {
            assert_eq!(result, Err(StoreFailure::OutOfRange));
        }
    }
}

#[test]
fn live_checkpoints_preserve_intent_and_wait_for_a_requested_pause() -> Result<(), DomainError> {
    let (running, binding) = selected()?;
    let requested = running.pause(running.execution().task, running.control_version())?;
    let observed = running.observed_pause(binding, true)?;
    for task in [&running, &observed] {
        let save = CommitPlan::checkpoint(task, sealed(binding, 1))?;
        check(&save, &[WriteAuthority::Checkpoint], None);
        assert_eq!(save.next().desired(), Desired::Run);
        assert_eq!(save.next().control_version(), task.control_version());
        assert_eq!(save.next().writers(), task.writers());
    }
    assert_eq!(
        CommitPlan::checkpoint(&requested, sealed(binding, 1)),
        Err(DomainError::NotReady)
    );
    let paused = requested.observed_pause(binding, true)?;
    let other = Binding {
        id: BindingId::new(11).expect("other"),
        ..binding
    };
    assert_eq!(
        CommitPlan::checkpoint(&paused, sealed(other, 1)),
        Err(DomainError::NotReady)
    );
    let first = sealed(binding, 1);
    let second = sealed(binding, 2);
    let stale = Err(DomainError::StaleSample);
    assert_eq!(CommitPlan::checkpoint(&paused, second.clone()), stale);
    let plan = CommitPlan::checkpoint(&paused, first.clone())?;
    check(&plan, &[WriteAuthority::Checkpoint], None);
    assert_eq!(plan.write(), &Write::Checkpoint(first.clone().into()));
    assert_eq!(plan.stop_targets().count(), 0);
    assert_eq!(plan.reconciliation_keys().count(), 0);
    assert!(plan.matches(Some(&paused), Claim::held_by(&paused)));
    let saved = plan.next();
    assert_eq!(saved.control_version(), paused.control_version());
    assert_eq!(saved.revision().get(), paused.revision().get() + 1);
    assert_eq!(saved.checkpoint_serial(), Some(first.serial()));
    assert_eq!(CommitPlan::checkpoint(saved, first), stale);
    assert!(CommitPlan::checkpoint(saved, second).is_ok());
    Ok(())
}

#[test]
fn only_restart_can_grant_a_new_writer_under_the_previous_claim() -> Result<(), DomainError> {
    let (task, binding) = selected()?;
    let old = task.execution();
    let paused = task
        .pause(old.task, task.control_version())?
        .observed_pause(binding, true)?;
    let checkpoint = sealed(binding, 1);
    let mut fresh = binding.attempt;
    fresh.execution.id = ExecutionId::new(12).expect("execution");
    fresh.execution.generation = Generation::new(2).expect("generation");
    fresh.execution.session.epoch = InstanceEpoch::new(6).expect("epoch");
    let stale = Err(DomainError::StaleSample);
    assert_eq!(CommitPlan::restart(&paused, &checkpoint, fresh), stale);
    let saved = CommitPlan::checkpoint(&paused, checkpoint.clone())?;
    let current = saved.next();
    assert_eq!(
        CommitPlan::restart(current, &sealed(binding, 2), fresh),
        stale
    );
    let resumed = current.resume(old.task, current.control_version())?;
    let restart = CommitPlan::restart(&resumed, &checkpoint, fresh)?;
    assert_eq!(restart.next().desired(), Desired::Run);
    assert!(restart.next().rechecking());
    let [
        mut same,
        mut older,
        mut instance,
        mut task,
        mut reused,
        mut skipped,
        mut second,
    ] = [fresh; 7];
    same.execution.session = old.session;
    older.execution.session.epoch = InstanceEpoch::new(4).expect("older");
    instance.execution.session.instance = InstanceId::new(8).expect("another instance");
    task.execution.task = TaskId::new(8).expect("another task");
    reused.execution.id = old.id;
    skipped.execution.generation = Generation::new(3).expect("skipped");
    second.number = Attempt::new(2).expect("second");
    for invalid in [same, older, instance, task, reused, skipped, second] {
        assert_eq!(
            CommitPlan::restart(current, &checkpoint, invalid),
            Err(DomainError::StaleExecution)
        );
    }
    let plan = CommitPlan::restart(current, &checkpoint, fresh)?;
    check(&plan, &[WriteAuthority::Restart], None);
    assert_eq!(plan.write(), &Write::Restart(fresh, checkpoint.serial()));
    assert!(plan.matches(Some(current), Claim::held_by(current)));
    assert!(!plan.matches(Some(current), Claim::held_by(plan.next())));
    assert_eq!(plan.stop_targets().count(), 0);
    assert_eq!(plan.reconciliation_keys().count(), 0);
    let next = plan.next();
    assert_eq!(next.completion(), Some(Completion::AllVerified));
    let latest = CommitPlan::checkpoint(current, seal_choice(binding, 2, choice(1), &[false]))?;
    assert_eq!(latest.next().completion(), Some(Completion::Incomplete));
    let fallback = CommitPlan::restart(latest.next(), &checkpoint, fresh)?;
    check(&fallback, &[WriteAuthority::Restart], None);
    assert_eq!(fallback.next().recorded_progress(), None);
    assert_eq!(next.execution(), fresh.execution);
    assert_eq!(next.desired(), Desired::Paused);
    assert_eq!(next.control_version(), current.control_version());
    assert_eq!(next.checkpoint_serial(), None);
    assert_eq!(
        next.selection(),
        Some(SelectionStatus::Pending(checkpoint.selection().key()))
    );
    assert!(next.rechecking());
    assert_eq!(
        next.resume(old.task, next.control_version()),
        Err(DomainError::NotReady)
    );
    Ok(())
}

#[test]
fn only_the_sharing_entry_can_seal_a_policy_or_request_an_upload_setting() -> Result<(), DomainError>
{
    use ito_domain::{SharingGoal, SharingPolicy};
    use ito_ports::{
        sharing::SharingDirective,
        store::{History, ProfileId, StoreEpoch},
    };

    let (task, binding) = selected()?;
    let history = History {
        profile: ProfileId::new(1).expect("profile"),
        epoch: StoreEpoch::new(2).expect("history"),
    };
    let policy = SharingPolicy::Seed(SharingGoal::CONTINUOUS);
    // A host shutdown can drain a Run task, but that snapshot must not
    // simultaneously issue a fresh authorization to move more bytes.
    let (picker, stats) = observation(binding, 1);
    let drained = Checkpoint::new(
        CheckpointSerial::new(1).expect("first"),
        binding,
        choice(1),
        picker,
        MeterBaseline::Drained(stats),
    )
    .expect("drained");
    assert!(CommitPlan::checkpoint(&task, drained.clone()).is_ok());
    assert_eq!(
        CommitPlan::authorize_sharing(history, &task, drained, policy.clone()),
        Err(DomainError::NotReady)
    );
    let incomplete = |serial| seal_choice(binding, serial, choice(1), &[false]);
    let config = CommitPlan::configure_sharing(&task, incomplete(1), policy.clone())?;
    let grant =
        CommitPlan::authorize_sharing(history, config.next(), sealed(binding, 2), policy.clone())?;
    let revoke = CommitPlan::authorize_sharing(
        history,
        grant.next(),
        incomplete(3),
        SharingPolicy::Disabled,
    )?;
    for (original, plan, setting) in [
        (&task, &config, None),
        (config.next(), &grant, Some(true)),
        (grant.next(), &revoke, Some(false)),
    ] {
        check(plan, &[WriteAuthority::Sharing], None);
        assert_eq!(plan.stop_targets().count(), 0);
        assert_eq!(plan.reconciliation_keys().count(), 0);
        assert_eq!(plan.next().control_version(), task.control_version());
        assert_eq!(plan.next().revision().get(), original.revision().get() + 1);
        assert!(plan.matches(Some(original), Claim::held_by(original)));
        assert!(!plan.matches(Some(plan.next()), Claim::held_by(original)));
        let Write::Sharing(snapshot, directive) = plan.write() else {
            panic!("sharing write")
        };
        assert_eq!(plan.next().checkpoint_serial(), Some(snapshot.serial()));
        assert_eq!(plan.next().completion(), Some(snapshot.completion()?));
        match directive {
            SharingDirective::Configure(saved) => {
                assert_eq!(saved, &policy);
                assert_eq!(setting, None);
            }
            SharingDirective::Authorize(_, action) => {
                assert_eq!(Some(action.enabled()), setting);
                assert_eq!(action.serial(), snapshot.serial());
                assert_eq!(action.history(), history);
                assert_eq!(action.binding(), binding);
                assert_eq!(action.selection(), snapshot.selection().key());
            }
        }
    }
    assert_eq!(
        CommitPlan::authorize_sharing(history, grant.next(), sealed(binding, 2), policy),
        Err(DomainError::StaleSample)
    );
    Ok(())
}

#[test]
fn retirement_moves_the_claim_without_granting_a_delivery_or_a_release() -> Result<(), DomainError>
{
    let (task, binding) = selected()?;
    let mut next = binding.attempt.execution;
    next.id = ExecutionId::new(12).expect("fresh");
    next.generation = Generation::new(2).expect("next");
    next.session.epoch = InstanceEpoch::new(6).expect("new");
    let plan = CommitPlan::retire(&task, next, RetirementCompletion::Preserve)?;
    check(&plan, &[WriteAuthority::Retirement], None);
    assert_eq!(plan.write(), &Write::Retire(next));
    assert_eq!(plan.stop_targets().count(), 0);
    assert_eq!(plan.reconciliation_keys().count(), 0);
    assert!(plan.matches(Some(&task), Claim::held_by(&task)));
    assert!(!plan.matches(Some(&task), Claim::held_by(plan.next())));
    assert_eq!(plan.next().execution(), next);
    assert_eq!(plan.next().creation(), ito_domain::Creation::Ready);
    assert!(plan.next().needs_full_recheck());
    assert_eq!(plan.next().recorded_progress(), None);
    let saved = CommitPlan::checkpoint(&task, sealed(binding, 1))?;
    for (decision, expected) in [
        (
            RetirementCompletion::Preserve,
            Some(Completion::AllVerified),
        ),
        (RetirementCompletion::Discard, None),
    ] {
        let plan = CommitPlan::retire(saved.next(), next, decision)?;
        check(&plan, &[WriteAuthority::Retirement], None);
        assert_eq!(plan.write(), &Write::Retire(next));
        assert_eq!(plan.next().completion(), expected);
        assert!(plan.next().needs_full_recheck());
    }
    Ok(())
}

#[test]
fn only_direct_playback_can_retract_one_completed_default_without_new_intent()
-> Result<(), DomainError> {
    let (task, binding) = selected()?;
    let mut owner = task.execution();
    owner.id = ExecutionId::new(12).expect("next");
    owner.generation = Generation::new(2).expect("next");
    owner.session.epoch = InstanceEpoch::new(6).expect("next");
    let complete = CommitPlan::checkpoint(&task, sealed(binding, 1))?;
    let partial = CommitPlan::checkpoint(&task, seal_choice(binding, 1, choice(1), &[false]))?;
    let parked = complete
        .next()
        .retire(owner, RetirementCompletion::Preserve)?;
    let paused = parked.pause(owner.task, parked.control_version())?;
    let limit = u32::try_from(ito_ports::checkpoint::MAX_PIECES).expect("bounded");
    assert_eq!(
        CommitPlan::invalidate_completion(&parked, limit),
        Err(DomainError::InvalidRange)
    );
    for task in [&parked, &paused] {
        let request = CommitPlan::recheck(
            task,
            ito_ports::acceptance::Recheck {
                task: owner.task,
                request: ito_domain::RequestId::new(10).expect("request"),
                expected: task.control_version(),
            },
        )?;
        check(&request, &[WriteAuthority::Acceptance], None);
        let verified = CommitPlan::finish_recheck(request.next())?;
        check(&verified, &[WriteAuthority::DirectRecheck], None);
        let replaced = CommitPlan::replace_missing(request.next())?;
        check(&replaced, &[WriteAuthority::Replacement], None);
        assert_eq!(replaced.next().completion(), None);
        assert!(replaced.next().recheck_requested());
        assert!(!verified.next().recheck_requested());
        assert_eq!(verified.next().completion(), task.completion());
        assert!(!verified.matches(Some(replaced.next()), Claim::held_by(task)));
        let plan = CommitPlan::invalidate_completion(task, 0)?;
        check(&plan, &[WriteAuthority::Playback], None);
        let next = plan.next();
        assert_eq!(next.revision().get(), task.revision().get() + 1);
        assert_eq!(next.control_version(), task.control_version());
        assert_eq!(next.desired(), task.desired());
        assert_eq!(next.execution(), task.execution());
        assert_eq!(next.recorded_progress(), None);
        assert!(next.inherited_selection() && next.needs_full_recheck());
        assert!(plan.matches(Some(task), Claim::held_by(task)));
        assert!(!plan.matches(Some(next), Claim::held_by(next)));
        assert_eq!(plan.stop_targets().count(), 0);
        assert_eq!(plan.reconciliation_keys().count(), 0);
        assert_eq!(
            CommitPlan::invalidate_completion(next, 0),
            Err(DomainError::NotReady)
        );
    }
    let replacement = paused.select(owner.task, paused.control_version(), &choice(1))?;
    let mut attempt = binding.attempt;
    attempt.execution = owner;
    for stale in [
        task.clone(),
        complete.next().clone(),
        parked.dispatch(attempt)?,
        partial
            .next()
            .retire(owner, RetirementCompletion::Preserve)?,
        complete
            .next()
            .retire(owner, RetirementCompletion::Discard)?,
        parked.freeze_after_restore()?,
        replacement,
        paused.remove(owner.task, paused.control_version())?.0,
    ] {
        assert_eq!(
            CommitPlan::invalidate_completion(&stale, 0),
            Err(DomainError::NotReady)
        );
    }
    Ok(())
}
