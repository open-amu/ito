//! Queue edits change the next ordinary admission, including after a clean
//! restart. Active offline writers hold their slots until explicitly removed.

use crate::{
    Activity, DomainError, ManagedProfile, PlanError, PrincipalId, ProfileClient, ProfileError,
    ProfileOptions, QueueMove, ServiceError, ShutdownState, StoreFailure, TaskEdit, TaskId,
    WaitReason,
    fixture::{add, eventually, next_window, profile, receipt, window},
};
use std::{sync::mpsc::sync_channel, time::Duration};

const WAIT: Duration = Duration::from_secs(45);

fn running(app: &ProfileClient, id: TaskId) -> crate::Execution {
    eventually(|| {
        let task = app.task(id).expect("writer");
        task.checkpoint_serial().is_some()
            && !task.rechecking()
            && task
                .writers()
                .bindings()
                .any(|writer| task.writers().binding_paused(writer) == Some(false))
    });
    app.task(id).expect("running").execution()
}

fn queued(app: &ProfileClient, id: TaskId) {
    eventually(|| {
        app.task_view(id).expect("waiting task").status.activity
            == Activity::Waiting(WaitReason::Capacity)
    });
    let task = app.task(id).expect("no writer");
    assert_eq!(task.last_attempt(), None);
    assert_eq!(task.checkpoint_serial(), None);
}

fn release_one(app: &ProfileClient, owner: TaskId, waiting: &[TaskId]) {
    app.remove(owner, None).expect("return one slot");
    let admitted = |id| {
        app.task(id)
            .expect("candidate")
            .checkpoint_serial()
            .is_some()
    };
    eventually(|| waiting.iter().copied().any(admitted));
    assert_eq!(
        waiting
            .iter()
            .copied()
            .filter(|id| admitted(*id))
            .collect::<Vec<_>>(),
        [waiting[0]]
    );
    running(app, waiting[0]);
}

fn stop_during_move(host: &ManagedProfile, app: &ProfileClient, task: TaskId) {
    let guard = app.shared.exclusive(task).expect("hold current edit");
    let (refused, wait) = sync_channel(0);
    let (retry, resume) = sync_channel(0);
    *app.shared.before_retry.lock().expect("gate") = Some(Box::new(move || {
        refused.send(()).expect("waiting");
        resume.recv_timeout(WAIT).expect("shutdown");
    }));
    std::thread::scope(|threads| {
        let pending =
            threads.spawn(|| app.configure_task(task, TaskEdit::Queue(QueueMove::Front), None));
        wait.recv_timeout(WAIT).expect("pending move");
        drop(guard);
        assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
        retry.send(()).expect("release caller");
        assert_eq!(pending.join().expect("move"), Err(ProfileError::Closed));
    });
}

#[test]
fn the_first_two_vacancies_after_reopen_follow_the_committed_moves() {
    let (_sessions, temp, host, app) = profile();
    let active: Vec<_> = (0..crate::SESSIONS.get())
        .map(|_| running(&app, add(&app, 2).task))
        .collect();
    let first = add(&app, 2).task;
    let second = add(&app, 2).task;
    let last = add(&app, 2);
    let pending = add(&app, 2);
    let cancelled = pending.task;
    let front = app
        .configure_task(cancelled, TaskEdit::Queue(QueueMove::Front), None)
        .expect("move to the front");
    assert_eq!(front.get(), pending.control_version.get() + 1);
    queued(&app, cancelled);
    app.remove(cancelled, Some(front))
        .expect("cancel while waiting");
    eventually(|| app.task(cancelled).expect("removed").is_released());

    let back = app
        .configure_task(first, TaskEdit::Queue(QueueMove::Back), None)
        .expect("move the earliest waiter to the back");
    let before = || TaskEdit::Queue(QueueMove::Before(second));
    let moved = app
        .configure_task(last.task, before(), Some(last.control_version))
        .expect("place the latest waiter before the second");
    assert_eq!(moved.get(), last.control_version.get() + 1);
    let committed = app.task(last.task).expect("committed");
    let unused = next_window(&app);
    assert_eq!(app.configure_task(last.task, before(), None), Ok(moved));
    assert_eq!(
        app.configure_task(last.task, before(), Some(last.control_version)),
        Err(
            ServiceError::from(PlanError::from(DomainError::VersionConflict {
                expected: last.control_version,
                actual: moved,
            }))
            .into()
        )
    );
    assert_eq!(app.task(last.task), Ok(committed));
    assert_eq!(window(&app), unused);
    let order = [last.task, second, first];
    for id in order {
        queued(&app, id);
    }
    for writer in &active {
        assert_eq!(running(&app, writer.task), *writer);
    }
    let pending_window = next_window(&app);
    stop_during_move(&host, &app, first);
    assert_eq!(
        app.configure_task(first, TaskEdit::Queue(QueueMove::Front), None),
        Err(ProfileError::Closed)
    );

    let options = ProfileOptions::new(
        temp.path().join("db").join("tasks.db"),
        temp.path().join("output"),
    )
    .expected(host.profile_id());
    let reopened = ManagedProfile::open(options).expect("same profile");
    let next = reopened.client(app.scope().principal).expect("new client");
    assert_eq!(receipt(&next, pending_window), None);
    assert_eq!(
        next.task(first).expect("still last").control_version(),
        back
    );
    for writer in &active {
        assert_ne!(running(&next, writer.task), *writer);
    }
    for id in order {
        queued(&next, id);
    }
    assert!(next.task(cancelled).expect("cancelled").is_released());
    assert_eq!(
        next.task(last.task)
            .expect("persisted move")
            .control_version(),
        moved
    );
    release_one(&next, active[0].task, &order);
    release_one(&next, active[1].task, &order[1..]);
    queued(&next, first);
    assert_eq!(reopened.shutdown(WAIT), Ok(ShutdownState::Clean));
}

#[test]
fn even_an_adjacent_anchor_must_belong_to_the_current_grant() {
    let (_sessions, _temp, host, app) = profile();
    let other = host
        .client(PrincipalId::new(2).expect("second principal"))
        .expect("grant");
    let own = add(&app, 2);
    let foreign = add(&other, 2);
    let unused = next_window(&app);
    assert_eq!(
        app.configure_task(
            own.task,
            TaskEdit::Queue(QueueMove::Before(foreign.task)),
            None
        ),
        Err(StoreFailure::Unauthorized.into())
    );
    assert_eq!(
        app.task(own.task).expect("no edit").control_version(),
        own.control_version
    );
    assert_eq!(window(&app), unused);
    host.revoke(app.scope().principal).expect("withdraw grant");
    assert_eq!(
        app.configure_task(own.task, TaskEdit::Queue(QueueMove::Back), None),
        Err(StoreFailure::Unauthorized.into())
    );
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
}
