//! Keep every managed writer at the start of retirement until shutdown
//! times out. The same workers must finish, each handing off exactly once.

mod reader;
mod sharing;

use crate::{
    Desired, ManagedProfile, PrincipalId, ProfileClient, ProfileError, ProfileOptions, Shared,
    ShutdownState, Task, TaskId,
    fixture::{add, eventually, profile},
};
use ito_ports::files::{FileStore, Manifest};
use std::{sync::mpsc, time::Duration};

const TIMEOUT: Duration = Duration::from_secs(45);

pub(super) fn before_retire(shared: &Shared, task: TaskId) {
    if let Some(entered) = shared.before_retire.get() {
        let (release, wait) = mpsc::channel();
        entered.send((task, release)).expect("report writer");
        // Dropping the senders also releases these workers on a test panic.
        let _ = wait.recv();
    }
}

fn running(app: &ProfileClient, task_id: TaskId) -> Task {
    eventually(|| {
        let task = app.task(task_id).expect("writer");
        task.checkpoint_serial().is_some()
            && !task.rechecking()
            && task
                .writers()
                .bindings()
                .any(|binding| task.writers().binding_paused(binding) == Some(false))
    });
    let task = app.task(task_id).expect("writer");
    assert_eq!(task.desired(), Desired::Run);
    assert!(task.confirmed_selection().is_some());
    assert!(!task.is_released());
    task
}

fn claim(app: &ProfileClient, task_id: TaskId) -> Manifest {
    let store = &app.shared.store;
    store.manifest(store.history(), task_id).expect("claim")
}

#[test]
fn eight_retiring_writers_keep_their_claims_across_shutdown_timeout_retry_and_reopen() {
    let (_sessions, temp, host, app) = profile();
    let mut writers = Vec::new();
    for _ in 0..crate::SESSIONS.get() {
        let task_id = add(&app, 2).task;
        writers.push((running(&app, task_id), claim(&app, task_id)));
    }

    let (entered, waiting) = mpsc::channel();
    app.shared.before_retire.set(entered).expect("install gate");
    assert_eq!(host.shutdown(Duration::ZERO), Ok(ShutdownState::TimedOut));
    let blocked: Vec<_> = writers
        .iter()
        .map(|_| waiting.recv_timeout(TIMEOUT).expect("retiring writer"))
        .collect();
    drop(waiting);
    assert_eq!(host.shutdown(Duration::ZERO), Ok(ShutdownState::TimedOut));
    assert_eq!(
        app.resume(crate::TaskId::new(1).expect("task"), None),
        Err(ProfileError::Closed)
    );
    app.shared.lock.check().expect("still owns the profile");
    for (task, files) in &writers {
        let task_id = task.execution().task;
        assert!(blocked.iter().any(|(waiting, _)| *waiting == task_id));
        let current = app.shared.task(task_id).expect("held writer");
        assert_eq!(current.execution(), task.execution());
        assert_eq!(current.control_version(), task.control_version());
        assert!(&claim(&app, task_id) == files);
    }
    drop(blocked);
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    assert_eq!(host.shutdown(Duration::ZERO), Ok(ShutdownState::Clean));
    assert!(matches!(
        app.shared.lock.check(),
        Err(ito_sqlite::StoreError::Closed)
    ));
    assert!(matches!(app.shared.roots(), Err(ProfileError::Closed)));

    let options = ProfileOptions::new(temp.path().join("db/tasks.db"), temp.path().join("output"))
        .expected(host.profile_id());
    let reopened = ManagedProfile::open(options).expect("reopen while old client lives");
    let next = reopened
        .client(PrincipalId::new(1).expect("principal"))
        .expect("new client");
    for (task, files) in writers {
        let old = task.execution();
        let current = running(&next, old.task);
        let new = current.execution();
        assert_ne!(new.id, old.id);
        assert_eq!(new.generation.get(), old.generation.get() + 1);
        assert_eq!(new.session.instance, old.session.instance);
        assert!(new.session.epoch.get() > old.session.epoch.get());
        assert!(current.revision().get() > task.revision().get());
        assert_eq!(current.control_version(), task.control_version());
        assert_eq!(current.confirmed_selection(), task.confirmed_selection());
        assert_eq!(current.download(), task.download());
        assert!(claim(&next, old.task) == files);
    }
    assert_eq!(reopened.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}

// Inject only the observation that an output write failed, not a
// successful sync. The real worker still has to close the original pins.
#[test]
fn one_resume_after_full_output_must_drain_the_old_writer_before_rechecking() {
    let (_sessions, _temp, host, app) = profile();
    let added = add(&app, 2);
    let task_id = added.task;
    let original = running(&app, task_id);
    let files = claim(&app, task_id);
    let (entered, waiting) = mpsc::channel();
    app.shared
        .before_retire
        .set(entered)
        .expect("retirement gate");
    *app.shared.output_full.lock().expect("output fault") = Some(task_id);
    eventually(|| {
        app.task_view(task_id).map(crate::status::obstacle) == Ok(Some(crate::status::DiskFull))
    });
    assert_eq!(waiting.try_recv().err(), Some(mpsc::TryRecvError::Empty));
    let control_version = original.control_version();
    assert_eq!(
        app.resume(task_id, Some(control_version)),
        Ok(control_version)
    );
    let (closing, release) = waiting.recv_timeout(TIMEOUT).expect("old writer closing");
    assert_eq!(closing, task_id);
    let held = app.task(task_id).expect("held writer");
    assert_eq!(held.execution(), original.execution());
    assert_eq!(held.writers(), original.writers());
    assert_eq!(held.control_version(), control_version);
    assert_eq!(held.desired(), Desired::Run);
    assert!(claim(&app, task_id) == files);
    release.send(()).expect("permit sync");
    eventually(|| app.task(task_id).expect("retiring").execution() != original.execution());
    let current = running(&app, task_id);
    assert_eq!(
        current.execution().generation.get(),
        original.execution().generation.get() + 1
    );
    assert_eq!(current.control_version(), control_version);
    assert_eq!(
        current.confirmed_selection(),
        original.confirmed_selection()
    );
    assert_eq!(
        current.completion(),
        Some(ito_domain::Completion::Incomplete)
    );
    assert!(current.revision().get() > original.revision().get());
    assert!(claim(&app, task_id) == files);
    assert_eq!(app.resume(task_id, None), Ok(control_version));
    app.remove(task_id, Some(control_version)).expect("remove");
    eventually(|| app.task(task_id).expect("drain").is_released());
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    assert!(waiting.try_recv().is_err());
}
