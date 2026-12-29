//! Picker shape, identity, counters and grants must agree before the
//! adapter can attempt a commit or the host can report sharing eligibility.

mod meter;
extern crate std;
use super::*;
use crate::{fixtures, sharing::assess};
use ito_domain::{
    FileId, FileManifest, InstanceEpoch, LayoutEntry, ManifestId, NonExecution, NonExecutionProof,
    SharingGoal,
};
use ito_ports::{checkpoint::DriverFormat, store::Write};

fn observation() -> (Task, Binding, Selection, Capture) {
    let writer = fixtures::binding();
    let task = fixtures::dispatched().bind(writer).expect("bound").0;
    let manifest_id = ManifestId::new(2).expect("manifest");
    let file_id = FileId::new(11).expect("file");
    let layout = FileManifest::new(
        manifest_id,
        4,
        &[
            LayoutEntry::Payload { file_id, bytes: 4 },
            LayoutEntry::Payload {
                file_id: FileId::new(12).expect("other"),
                bytes: 3,
            },
        ],
    )
    .expect("layout");
    let choice = Selection::new(&layout, manifest_id, &[file_id]).expect("select");
    let receipt = choice
        .confirm(&layout, choice.selection_version(), &[true, false])
        .expect("proof");
    let task = task
        .select(task.execution().task, task.control_version(), &choice)
        .expect("choice")
        .confirm_selection(writer, &receipt)
        .expect("verified")
        .expect("updated");
    let actual = Capture {
        format: DriverFormat::new("test/1").expect("format"),
        verified: std::vec![true, false],
        downloaded_bytes: 4,
        uploaded_bytes: 0,
        active_ms: 0,
        needs_recheck: false,
    };
    (task, writer, choice, actual)
}

#[test]
fn only_complete_filtered_observations_can_qualify_and_mixed_samples_are_rejected() {
    let (task, writer, choice, mut actual) = observation();
    let baseline = sample(writer, 4, 1, None).expect("sample");
    let inspect = |capture: &Capture| {
        assess(
            &task,
            writer,
            &choice,
            capture,
            baseline.clone(),
            &SharingGoal::CONTINUOUS,
        )
    };
    let partial = inspect(&actual).expect("wanted");
    assert_eq!(partial.completion(), Completion::WantedOnly);
    assert!(!partial.eligible());
    actual.verified[1] = true;
    assert!(inspect(&actual).expect("all").eligible());
    actual.needs_recheck = true;
    assert!(inspect(&actual).is_err());
    actual.verified[0] = false;
    let damaged = inspect(&actual).expect("filtered");
    assert_eq!(damaged.completion(), Completion::Incomplete);
    assert!(!damaged.eligible());
    actual.downloaded_bytes = 5;
    assert!(inspect(&actual).is_err());
    actual.downloaded_bytes = 4;
    actual.uploaded_bytes = 1;
    assert!(inspect(&actual).is_err());
    actual.uploaded_bytes = 0;
    actual.active_ms = 1;
    assert!(inspect(&actual).is_err());
    actual.active_ms = 0;
    actual.verified.pop();
    assert!(inspect(&actual).is_err());
}

#[test]
fn identical_capture_does_not_advance_the_clock_or_consume_an_event() {
    let (task, writer, choice, actual) = observation();
    let stats = sample(writer, 4, 1, None).expect("first");
    let live = MeterBaseline::Open(stats.clone());
    assert_eq!(sample(writer, 4, 400, Some(&live)), Ok(stats.clone()));
    assert!(sample(writer, 5, 1, Some(&live)).is_err());
    let reset = sample(writer, 0, 2, Some(&live)).expect("counter reset");
    assert_eq!(reset.downloaded_bytes(), 4);
    assert!(reset.gaps().download);
    let paused = task
        .pause(task.execution().task, task.control_version())
        .expect("intent")
        .observed_pause(writer, true)
        .expect("pause");
    let stats = MeterBaseline::Drained(stats);
    let sealed = plan_checkpoint(&paused, choice.clone(), actual.clone(), stats.clone(), None)
        .expect("valid")
        .expect("advance");
    let Write::Checkpoint(checkpoint) = sealed.write() else {
        panic!("wrong authority")
    };
    let repeat =
        plan_checkpoint(sealed.next(), choice, actual, stats, Some(checkpoint)).expect("repeat");
    assert!(repeat.is_none());
}

#[test]
fn a_retry_requires_the_original_claim_session_and_a_conclusive_inventory() {
    let (task, writer, choice, actual) = observation();
    let paused = task
        .pause(task.execution().task, task.control_version())
        .expect("intent")
        .observed_pause(writer, true)
        .expect("pause");
    let stats = sample(writer, 4, 1, None).expect("sample");
    let sealed = plan_checkpoint(&paused, choice, actual, MeterBaseline::Drained(stats), None)
        .expect("valid")
        .expect("sealed");
    let Write::Checkpoint(snapshot) = sealed.write() else {
        panic!("not sealed")
    };
    let old = sealed.next();
    let session = Session {
        epoch: InstanceEpoch::new(3).expect("later"),
        ..old.execution().session
    };
    let fresh = ExecutionId::new(10).expect("unused");
    assert_eq!(
        plan_restart(old, Claim::Unknown, snapshot, fresh, session),
        Err(PlanError::OwnershipUnverified)
    );
    let granted = plan_restart(old, Claim::held_by(old), snapshot, fresh, session).expect("grant");
    let Write::Restart(attempt, _) = *granted.write() else {
        panic!("missing grant")
    };
    let unknown = granted.next().mark_uncertain(attempt).expect("lost reply");
    let claim = Claim::held_by(&unknown);
    assert!(plan_retry_restart(&unknown, claim, snapshot, session).is_err());
    let ready = unknown
        .confirm_non_execution(NonExecution {
            attempt,
            proof: NonExecutionProof::CompleteInventory,
        })
        .expect("absent");
    assert!(plan_retry_restart(&ready, claim, snapshot, old.execution().session).is_err());
    assert!(plan_retry_restart(&ready, Claim::held_by(old), snapshot, session).is_err());
    let retry = plan_retry_restart(&ready, claim, snapshot, session).expect("retry");
    let Write::Restart(next, serial) = *retry.write() else {
        panic!("missing retry")
    };
    assert_eq!(next.execution, attempt.execution);
    assert_eq!(next.number.get(), 2);
    assert_eq!(serial, snapshot.serial());
}

// A bitmap that omits the selected piece cannot tell whether the old
// writer downloaded that piece after this observation.
fn saved_with_only_the_unselected_piece() -> (Checkpoint, Selection) {
    let (_, writer, choice, mut actual) = observation();
    actual.verified = std::vec![false, true];
    let saved = Checkpoint::new(
        CheckpointSerial::new(1).expect("serial"),
        writer,
        choice.clone(),
        actual,
        MeterBaseline::Open(sample(writer, 4, 1, None).expect("baseline")),
    )
    .expect("snapshot");
    (saved, choice)
}

#[test]
fn a_matching_format_cannot_hide_post_seal_pieces_of_a_registered_torrent() {
    use ito_ports::sources::{ContentId, MetainfoStatus::*};

    let (saved, choice) = saved_with_only_the_unselected_piece();
    let content = ContentId::V1([1; 20]);
    let scan = |status| plan_recheck(&saved, &choice, saved.format(), status);
    for registered in [Admitted(content), Supplied(content)] {
        assert_eq!(scan(registered), Ok(std::vec![true, false]));
    }
    assert_eq!(scan(Absent), Ok(std::vec![false, false]));
    assert_eq!(scan(Legacy), Err(PlanError::OwnershipUnverified));
}

#[test]
fn a_different_piece_format_never_authorizes_a_changed_layout_or_changed_files() {
    let (saved, choice) = saved_with_only_the_unselected_piece();
    let format = DriverFormat::new("test/2").expect("new semantics");
    assert_eq!(
        recheck_candidates(&saved, &choice, &format).expect("full scan"),
        [true, false]
    );
    assert_eq!(
        recheck_candidates(&saved, &choice, saved.format()).expect("filtered"),
        [false, false]
    );

    let other = FileId::new(12).expect("other file");
    let changed =
        Selection::new(choice.manifest(), choice.manifest_id(), &[other]).expect("new files");
    let layout = FileManifest::new(
        choice.manifest_id(),
        4,
        &[LayoutEntry::Payload {
            file_id: choice.files()[0],
            bytes: 7,
        }],
    )
    .expect("same piece count, different slots");
    let remapped = Selection::new(&layout, choice.manifest_id(), choice.files()).expect("remapped");
    for label in [&format, saved.format()] {
        assert_eq!(
            recheck_candidates(&saved, &changed, label),
            Err(DomainError::InvalidSelection.into())
        );
        assert_eq!(
            recheck_candidates(&saved, &remapped, label),
            Err(DomainError::ManifestChanged.into())
        );
    }
}

#[test]
fn retirement_uses_all_selected_pieces_without_borrowing_an_earlier_bitmap() {
    let (task, _, choice, _) = observation();
    let mut owner = task.execution();
    owner.generation = Generation::new(2).expect("successor");
    owner.id = ExecutionId::new(182).expect("fresh");
    owner.session.epoch = InstanceEpoch::new(88).expect("fresh");
    let plan =
        plan_retire(&task, owner, ito_domain::RetirementCompletion::Preserve).expect("retire");
    assert!(plan.next().rechecking());
    assert!(plan.next().needs_full_recheck());
    assert_eq!(plan_full_recheck(&choice), Ok(std::vec![true, false]));
}
