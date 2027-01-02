//! Delivery and physical pause remain separate obligations.

use super::*;
use crate::{PlanError, fixtures::ready};
use ito_domain::{DomainError, RequestId};
use ito_ports::acceptance::Recheck;

#[test]
fn a_task_without_files_never_acquires_a_check_or_a_dispatch_right() {
    let task = ready();
    let request = Recheck {
        request: RequestId::new(27).expect("request"),
        task: task.execution().task,
        expected: task.control_version(),
    };
    assert_eq!(
        plan_request_recheck(request, None),
        Err(PlanError::TaskNotFound)
    );
    assert_eq!(
        plan_request_recheck(request, Some(&task)),
        Err(DomainError::NotReady.into())
    );
}

fn request(task: &Task) -> Recheck {
    Recheck {
        request: RequestId::new(10).expect("request"),
        task: task.execution().task,
        expected: task.control_version(),
    }
}

#[test]
fn a_check_preserves_the_choice_and_writer_evidence_and_has_no_send_right() {
    use crate::fixtures::{ASSIGNMENT as owner, CREATE, binding};
    use ito_domain::{
        BindingId, CreateOutcome, CreateRejection, FileId, FileManifest, LayoutEntry, ManifestId,
        Recheck as Stage, RejectionCode, Selection, Start, TaskId,
    };
    use ito_ports::store::{Claim, Write};
    let file = FileId::new(3).expect("file");
    let id = ManifestId::new(4).expect("manifest");
    let manifest = FileManifest::new(
        id,
        8,
        &[LayoutEntry::Payload {
            file_id: file,
            bytes: 2,
        }],
    )
    .expect("layout");
    let choice = Selection::new(&manifest, id, &[file]).expect("choice");
    let add = |start| {
        Task::add(
            owner.task,
            owner.execution,
            owner.session,
            CREATE.download,
            start,
            &choice,
        )
        .expect("add")
    };
    let run = add(Start::Run);
    let paused = add(Start::Paused);
    let writer = binding();
    let sent = run.dispatch(writer.attempt).expect("dispatch");
    let bound = sent.bind(writer).expect("writer").0;
    let stopped = bound
        .pause(owner.task, bound.control_version())
        .expect("pause");
    for (task, stage) in [
        (&run, Stage::Queued),
        (&paused, Stage::Queued),
        (&bound, Stage::Retiring),
        (&stopped, Stage::Retiring),
    ] {
        let command = request(task);
        let plan = plan_request_recheck(command, Some(task)).expect("accept");
        assert!(plan.matches(Some(task), Claim::held_by(task)));
        assert_eq!(plan.write(), &Write::Recheck(command.request));
        assert_eq!(plan.stop_targets().count(), 0);
        assert_eq!(plan.reconciliation_keys().count(), 0);
        let next = plan.next();
        assert_eq!(next.desired(), task.desired());
        assert_eq!(next.writers(), task.writers());
        assert_eq!(next.selection(), task.selection());
        assert_eq!(next.recheck(), stage);
        assert_eq!(
            next.control_version().get(),
            task.control_version().get() + 1
        );
        assert_eq!(next.revision().get(), task.revision().get() + 1);
        assert_eq!(
            plan_request_recheck(request(next), Some(next)),
            Err(DomainError::UnchangedIntent.into())
        );
        assert_eq!(
            plan_request_recheck(command, Some(next)),
            Err(DomainError::VersionConflict {
                expected: command.expected,
                actual: next.control_version()
            }
            .into())
        );
        assert!(next.finish_recheck().is_err());
        if stage == Stage::Retiring {
            assert_eq!(next.replace_missing(), Err(DomainError::NotReady));
        }
    }
    let wrong = Recheck {
        task: TaskId::new(42).expect("foreign"),
        ..request(&run)
    };
    assert_eq!(
        plan_request_recheck(wrong, Some(&run)),
        Err(DomainError::TaskMismatch.into())
    );
    let uncertain = sent.mark_uncertain(writer.attempt).expect("lost");
    let frozen = run.freeze_after_restore().expect("restore");
    let conflict = bound
        .compare_create_outcome(
            writer.attempt,
            CreateOutcome::Bound(BindingId::new(43).expect("second")),
        )
        .expect("attempt")
        .expect("conflict")
        .0;
    let rejected = sent
        .reject_create(CreateRejection {
            attempt: writer.attempt,
            reason: RejectionCode::new(5).expect("reason"),
        })
        .expect("reject");
    for task in [sent, uncertain, frozen, conflict, rejected] {
        assert_eq!(
            plan_request_recheck(request(&task), Some(&task)),
            Err(DomainError::NotReady.into())
        );
    }
    for task in [run, bound] {
        let removed = task
            .remove(owner.task, task.control_version())
            .expect("remove")
            .0;
        assert_eq!(
            plan_request_recheck(request(&removed), Some(&removed)),
            Err(DomainError::AlreadyRemoved.into())
        );
    }
}
