//! The first sharing sample after an edit can precede the next regular
//! network turn. Inspect the real gate before that turn can reopen it.

use super::*;
use crate::{FileId, QueueMove, TaskEdit, TaskLimits};

fn ceiling(connections: u32) -> TaskEdit {
    TaskEdit::Limits(TaskLimits::new(Some(connections), None, None).expect("ceiling"))
}

#[test]
fn a_local_edit_keeps_the_active_gate_through_the_first_sharing_sample() {
    active(|app, worker, binding, current| {
        let task_id = worker.task_id;
        let _waiting = add(app, 2);
        let mut control_version = current.control_version();
        for edit in [
            TaskEdit::Prefer(vec![FileId::new(2).expect("selected")]),
            TaskEdit::Queue(QueueMove::Back),
            ceiling(9), // The profile still grants eight.
            TaskEdit::Prefer(Vec::new()),
        ] {
            let next = app
                .configure_task(task_id, edit, Some(control_version))
                .expect("edit");
            assert_ne!(next, control_version);
            control_version = next;
            let task = app.task(task_id).expect("accepted");
            worker.sharing = None;
            assert_eq!(
                worker.network_turn(&task, binding, DriveAction::Restrict),
                Ok(DriveOutcome::Done)
            );
            assert!(worker.driver.swarm(binding).expect("review").upload_enabled);
            worker
                .act(DriveAction::Sharing, &task, Some(binding))
                .expect("sample");
            assert!(
                worker
                    .driver
                    .swarm(binding)
                    .expect("sampled")
                    .upload_enabled
            );
            assert_eq!(worker.sharing, Some(SharingReply::Active));
            assert_eq!(worker.network.started.map(|v| v.1), Some(next));
        }
    });
}

#[test]
fn a_hidden_reduction_still_shuts_the_gate_before_a_later_expansion() {
    active(|app, worker, binding, current| {
        let task_id = worker.task_id;
        let store = &*app.shared.store;
        let prior = store
            .sharing_status(store.history(), &current)
            .expect("status")
            .latest
            .expect("active grant");
        let lower = app
            .configure_task(task_id, ceiling(1), Some(current.control_version()))
            .expect("restrict");
        app.configure_task(task_id, ceiling(8), Some(lower))
            .expect("restore");
        let task = app.task(task_id).expect("current");
        worker.sharing = None;
        assert_eq!(
            worker.network_turn(&task, binding, DriveAction::Restrict),
            Ok(DriveOutcome::More)
        );
        assert_eq!(worker.network.started, None);
        assert!(!worker.driver.swarm(binding).expect("closed").upload_enabled);
        assert_eq!(worker.driver.share(prior), Ok(SharingReply::Stopped));

        // After real withdrawal, a verified expansion still needs the
        // ordinary transfer turn and a fresh sharing grant.
        restrict(app, worker, binding);
        assert_eq!(worker.network.started, None);
        worker
            .act(DriveAction::Sharing, &task, Some(binding))
            .expect("still stopped");
        assert_eq!(worker.sharing, Some(SharingReply::Stopped));
        assert!(
            !worker
                .driver
                .swarm(binding)
                .expect("stopped")
                .upload_enabled
        );
        let ready = app.task(task_id).expect("ready");
        worker
            .network_turn(&ready, binding, DriveAction::Network)
            .expect("start");
        worker.observe(&ready, binding).expect("observe");
        worker
            .act(DriveAction::Sharing, &ready, Some(binding))
            .expect("renew");
        assert_eq!(worker.sharing, Some(SharingReply::Active));
        let next = store
            .sharing_status(store.history(), &app.task(task_id).expect("granted"))
            .expect("status")
            .latest
            .expect("new grant");
        assert!(next.enabled() && next.serial().get() > prior.serial().get());
        assert_eq!(worker.driver.share(prior), Err(StoreFailure::StalePlan));
    });
}

#[test]
fn a_late_picker_review_cannot_bridge_pause_and_resume() {
    active(|app, worker, binding, current| {
        let task_id = worker.task_id;
        let control_version = app
            .configure_task(
                task_id,
                TaskEdit::Prefer(vec![FileId::new(2).expect("selected")]),
                Some(current.control_version()),
            )
            .expect("prefer");
        let edited = app.task(task_id).expect("edited");
        let paused = app.pause(task_id, Some(control_version)).expect("pause");
        app.resume(task_id, Some(paused)).expect("resume");
        worker.sharing = None;
        assert_eq!(
            worker.network_turn(&edited, binding, DriveAction::Restrict),
            Err(ProfileError::Storage(StoreFailure::StalePlan))
        );
        let resumed = app.task(task_id).expect("current");
        assert_eq!(
            worker.network_turn(&resumed, binding, DriveAction::Restrict),
            Ok(DriveOutcome::More)
        );
        assert_eq!(worker.network.started, None);
        assert!(!worker.driver.swarm(binding).expect("closed").upload_enabled);
    });
}
