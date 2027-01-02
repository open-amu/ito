//! A finished file must neither take a ninth download slot nor keep its
//! shared read lock when the queue can admit the original download.

use super::*;
use crate::WaitReason;

pub(super) fn worker(app: &ProfileClient, task: TaskId, direct: bool) -> Arc<PlaybackWake> {
    let registrations = app.shared.playback.0.lock().expect("sessions");
    let session = &registrations[&task.get()];
    let writerless = session.driver.is_none();
    let WorkerSlot::Active(worker) = &session.worker else {
        panic!("missing playback worker");
    };
    let group = worker.group;
    let wake = Arc::clone(&worker.wake);
    drop(registrations);
    assert_eq!(writerless, direct);
    assert_eq!(group.direct, direct);
    wake
}

#[test]
fn a_queued_episode_keeps_the_same_reader_when_a_slot_opens_before_delivery() {
    let (_sessions, temp, host, app) = profile();
    let id = one_finished(&app);
    let paused = pause(&app, id);
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    let (host, app) = reopen(&temp);
    *app.shared.queue_time.lock().expect("slot clock") = Some(Duration::ZERO);
    let active = (0..crate::SESSIONS.get())
        .map(|_| {
            let task = add(&app, 2).task;
            eventually(|| running(&app, task));
            (
                app.task(task).expect("active"),
                Arc::downgrade(&driver(&app, task)),
            )
        })
        .collect::<Vec<_>>();
    let resumed = app.resume(id, Some(paused)).expect("queue selection");
    eventually(|| {
        app.task_view(id).expect("queued").status.activity
            == Activity::Waiting(WaitReason::Capacity)
    });
    let queued = app.task(id).expect("sealed");
    assert_eq!(queued.completion(), Some(Incomplete));
    assert!(queued.writers().is_empty() && queued.last_attempt().is_none());
    let reader = app.open_reader(id, file(COUNT), TIMEOUT).expect("last");
    let cancelled = app.open_reader(id, file(COUNT), TIMEOUT).expect("sibling");
    let late = app
        .open_reader(id, file(COUNT), TIMEOUT)
        .expect("later seek");
    cancelled.cancel();
    let mut untouched = [0xcc; 4];
    assert_eq!(
        cancelled.read_at(0, &mut untouched, TIMEOUT),
        Err(ProfileError::Cancelled)
    );
    assert_eq!(untouched, [0xcc; 4]);
    read(&reader, 0);
    let previous = worker(&app, id, true);
    assert_eq!(app.task(id), Ok(queued.clone()));
    assert!(
        !app.shared
            .demand
            .reader_pending(&queued, app.shared.demand.now())
    );
    let unchanged = |(before, owner): &(crate::Task, std::sync::Weak<Driver>)| {
        let task = before.execution().task;
        assert!(running(&app, task));
        assert_eq!(
            app.task(task).expect("same task").execution(),
            before.execution()
        );
        assert!(Arc::ptr_eq(
            &owner.upgrade().expect("retained"),
            &driver(&app, task)
        ));
    };
    active.iter().for_each(unchanged);

    // Hold the caller's old reply only. The direct worker can release the
    // read group, and the new writer can verify the entire selection.
    let client = app.clone();
    let vacate = active[0].0.clone();
    *previous.before_delivery.lock().expect("gate") = Some(Box::new(move || {
        client
            .remove(vacate.execution().task, Some(vacate.control_version()))
            .expect("free one slot");
        eventually(|| running(&client, id));
    }));
    read(&reader, PIECE as i64 - 31);
    assert!(!Arc::ptr_eq(&previous, &worker(&app, id, false)));
    assert!(previous.is_closed());
    read(&late, 33);
    late.cancel();
    let live = app.task(id).expect("rechecked");
    assert_eq!(live.execution(), queued.execution());
    assert_eq!(live.control_version(), resumed);
    assert_eq!(live.progress(), queued.progress());
    assert_eq!(live.desired(), Desired::Run);
    assert!(running(&app, id));
    active[1..].iter().for_each(unchanged);
    read(&reader, 7);
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    assert_eq!(app.shared.scheduler.playback_bytes(), Ok(0));
}
