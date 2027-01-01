//! A parked completion must not acquire a new playback request if only the
//! host can unblock it. A scheduled retry still needs the reader's request.

use super::*;
use crate::{
    FileId, ProfileClient, fixture,
    session::{Hold, Local, Observation, RouteFact},
};

#[test]
fn a_blocked_reader_cannot_take_the_only_yield_request_from_a_completed_writer() {
    let _sessions = fixture::sessions();
    let (_temp, app, _) = fixture::unscheduled();
    let shared = &app.shared;
    let first = fixture::add(&app, 2).task;
    let second = fixture::add(&app, 1).task;
    let mut slots = Slots::default();
    let signal = Arc::new(Signal::new());
    // Step the first writer on this thread. Keep its place in the ordered scan.
    slots.active.insert(
        first.get(),
        Slot {
            task_id: first,
            signal: signal.clone(),
            worker: thread::spawn(|| Ok(SessionExit::Finished)),
        },
    );
    slots.spawn(shared, second).expect("second writer");
    let next = &slots.active[&second.get()].signal;
    fixture::eventually(|| next.eligible().is_some());
    assert_eq!(
        app.task(second).expect("complete").completion(),
        Some(crate::Completion::WantedOnly)
    );
    let edit = shared.exclusive(second).expect("hold yield until observed");
    let mut requests = Vec::new();
    SessionWorker::with_blocked_reader(&app, first, &signal, || {
        for _ in 0..2 {
            slots.request_capacity(waiters(1), |_, _| true);
            requests.push([signal.requested(), next.requested()]);
        }
    });
    drop(edit);
    shared.stop();
    slots.join(shared).expect("join");
    shared.announcers.join().expect("announcers");
    finish::certify(shared, &mut slots).expect("clean");
    assert_eq!(
        requests,
        [[false, true], [false, true], [true, false], [true, false]]
    );
}

#[test]
fn missing_metainfo_requires_the_host_before_a_parked_reader_can_retry() {
    let (error, requested) = open_parked(|_, _| Report::Waiting(Parked::NoMetainfo));
    assert_eq!(error, Some(ProfileError::Storage(StoreFailure::StalePlan)));
    assert!(!requested);
}

#[test]
fn a_lost_worker_cannot_take_a_new_reader_request() {
    let (error, requested) = open_parked(|_, _| Report::LostWorker);
    assert_eq!(error, Some(ProfileError::Storage(StoreFailure::StalePlan)));
    assert!(!requested);
}

#[test]
fn a_confirmed_choice_cannot_reopen_after_its_worker_was_lost() {
    let _sessions = fixture::sessions();
    let (_temp, app, _) = fixture::unscheduled();
    let shared = &app.shared;
    let id = fixture::add(&app, 1).task;
    let mut slots = Slots::default();
    slots.spawn(shared, id).expect("session");
    fixture::eventually(|| slots.active[&id.get()].signal.eligible().is_some());
    let writer = app.task(id).expect("completed writer");
    assert!(writer.confirmed_selection().is_some() && !writer.writers().all_paused());
    // A panic detaches playback before the coordinator learns of the
    // lost worker. The durable choice can still look ready to open.
    shared.playback.stop(id).expect("detach");
    shared.parking.lost_worker(id, Some(&writer));
    let error = app
        .open_reader(id, FileId::new(1).expect("selected"), Duration::ZERO)
        .err();
    shared.stop();
    slots.join(shared).expect("stop session");
    shared.announcers.join().expect("announcers");
    finish::certify(shared, &mut slots).expect("no live session");
    assert_eq!(error, Some(ProfileError::Storage(StoreFailure::StalePlan)));
}

#[test]
fn a_refused_metainfo_check_stays_blocked_after_the_writer_yields() {
    let (error, requested) = open_parked(|writer, _| {
        Report::Live(
            Hold::Normal(Local::Metainfo),
            RouteFact::Pending,
            Observation {
                execution: writer.execution().id,
                network: None,
                listening: crate::Listening::Off,
                families: None,
                flow: None,
                checking: None,
                sharing: false,
                pending: false,
            },
        )
    });
    assert_eq!(error, Some(ProfileError::Storage(StoreFailure::StalePlan)));
    assert!(!requested);
}

#[test]
fn a_sealed_selection_does_not_request_a_writer_for_a_delayed_retry() {
    let (error, requested) = open_parked(|_, since| {
        Report::Waiting(Parked::Recheck {
            since,
            delay: Duration::from_secs(1),
        })
    });
    assert_eq!(error, Some(ProfileError::Storage(StoreFailure::Busy)));
    assert!(!requested);
}

#[test]
fn a_late_heartbeat_alone_cannot_request_a_writer_for_a_sealed_selection() {
    let (error, requested) = open_parked(|_, _| Report::Waiting(Parked::Unavailable));
    assert_eq!(error, Some(ProfileError::Storage(StoreFailure::Busy)));
    assert!(!requested);
}

#[test]
fn a_rejected_successor_cannot_keep_a_reader_waiting_for_its_inherited_choice() {
    use crate::{Driver, coordinator::Coordinator};
    use ito_domain::Creation;
    use ito_ports::files::FileStore;
    use ito_runtime::Delivery;

    let _sessions = fixture::sessions();
    let (_temp, app, other) = fixture::unscheduled();
    let shared = &app.shared;
    let mut owner = Coordinator::default();
    let (_, ready) = yield_completed(&app, &mut owner.slots);
    let id = ready.execution().task;
    let session = ready.execution().session;
    let store = &*shared.store;
    let history = store.history();
    let root = shared.output(id).expect("root").root;
    let claim = store.manifest(history, id).expect("claim");
    // The content matches the grant, but the driver rejects the wrong
    // download identity before starting a writer.
    let other = app.task(other.task).expect("other task").download();
    assert_ne!(other, ready.download());
    shared.lock.register(session).expect("registration");
    let driver = Driver::new(
        session,
        history,
        other,
        ready.latest_selection().expect("choice").manifest_id,
        fixture::TORRENT.to_vec(),
        64,
    )
    .expect("successor");
    let attempt = Delivery::new(store, history, &driver, &shared.scheduler)
        .dispatch_files(id, &*root)
        .expect("dispatch");
    driver.close().expect("join");
    shared.lock.retire(session).expect("retire");
    let rejected = app.task(id).expect("rejected");
    assert!(matches!(rejected.creation(), Creation::Rejected(n, _) if n == attempt.number));
    assert!(rejected.rechecking() && rejected.selection().is_some());
    let open = || {
        app.open_reader(id, FileId::new(1).expect("selected"), Duration::ZERO)
            .err()
    };
    let key = crate::fixture::next_window(&app);
    *shared.before_retry.lock().expect("gate") = Some(Box::new(|| {
        panic!("a rejected writer cannot accept the selection")
    }));
    assert_eq!(
        app.select(
            id,
            Some(rejected.control_version()),
            &[FileId::new(1).expect("file")]
        ),
        Err(ProfileError::Storage(StoreFailure::StalePlan))
    );
    assert_eq!(crate::fixture::receipt(&app, key), None);
    let first = open();
    assert_eq!(
        owner.admit(shared, shared.delivery_snapshot(id)),
        Ok(Some(Parked::Unavailable))
    );
    let retry = open();
    assert_eq!(app.task(id), Ok(rejected.clone()));
    assert!(store.manifest(history, id) == Ok(claim));
    assert!(!owner.slots.active(id));
    assert!(!shared.demand.reader_pending(&rejected, shared.demand.now()));
    shared.stop();
    shared.announcers.join().expect("announcers");
    finish::certify(shared, &mut owner.slots).expect("no live session");
    for result in [first, retry] {
        assert_eq!(result, Some(ProfileError::Storage(StoreFailure::StalePlan)));
    }
}

#[test]
fn an_unproven_exit_stops_playback_retries_until_the_current_intent_changes() {
    use crate::{Driver, coordinator::Coordinator};
    use ito_ports::{control::Progress, files::FileStore};
    use ito_runtime::{Controls, Delivery};

    let _sessions = fixture::sessions();
    let (_temp, app, _) = fixture::unscheduled();
    let shared = &app.shared;
    let mut owner = Coordinator::default();
    let (_, ready) = yield_completed(&app, &mut owner.slots);
    let id = ready.execution().task;
    let session = ready.execution().session;
    let store = &*shared.store;
    let history = store.history();
    let root = shared.output(id).expect("root").root;
    // The coordinator cannot certify the exit of a writer registered
    // in this process. Stop before the inherited choice is read back.
    shared.lock.register(session).expect("registration");
    let driver = Driver::new(
        session,
        history,
        ready.download(),
        ready.latest_selection().expect("choice").manifest_id,
        fixture::TORRENT.to_vec(),
        64,
    )
    .expect("successor");
    Delivery::new(store, history, &driver, &shared.scheduler)
        .dispatch_files(id, &*root)
        .expect("dispatch");
    let checking = app.task(id).expect("writer");
    let binding = checking.writers().bindings().next().expect("binding");
    assert!(checking.rechecking() && checking.checkpoint_serial().is_none());
    let claim = store.manifest(history, id).expect("claim");
    let open = || {
        app.open_reader(id, FileId::new(1).expect("selected"), Duration::ZERO)
            .err()
    };
    assert_eq!(open(), Some(ProfileError::Storage(StoreFailure::Busy)));
    assert_eq!(
        owner.admit(shared, shared.delivery_snapshot(id)),
        Ok(Some(Parked::ExitRequired))
    );
    let refused = open();
    assert_eq!(app.task(id), Ok(checking.clone()));
    assert!(store.manifest(history, id) == Ok(claim));
    assert!(!shared.demand.reader_pending(&checking, shared.demand.now()));

    let pause = app
        .pause(id, Some(checking.control_version()))
        .expect("pause");
    assert_eq!(
        shared.parking.get(&app.task(id).expect("paused")),
        Report::Idle
    );
    app.remove(id, Some(pause)).expect("remove");
    let controls = Controls::new(store, history, &driver, &shared.scheduler);
    fixture::eventually(|| controls.drive(binding).expect("original stop") == Progress::Drained);
    driver.close().expect("join");
    shared.lock.retire(session).expect("retire");
    assert_eq!(owner.admit(shared, shared.delivery_snapshot(id)), Ok(None));
    assert!(app.task(id).expect("released").is_released());
    shared.stop();
    shared.announcers.join().expect("announcers");
    finish::certify(shared, &mut owner.slots).expect("no live session");
    assert_eq!(
        refused,
        Some(ProfileError::Storage(StoreFailure::StalePlan))
    );
}

fn yield_completed(app: &ProfileClient, slots: &mut Slots) -> (Task, Task) {
    let shared = &app.shared;
    let id = fixture::add(app, 1).task;
    slots.spawn(shared, id).expect("session");
    fixture::eventually(|| slots.active[&id.get()].signal.eligible().is_some());
    let original = app.task(id).expect("completed writer");
    let waiting = fixture::add(app, 2);
    slots.request_capacity(
        [SlotPressure::test_request(
            waiting.task,
            waiting.control_version,
            ito_engine::drive::queue::QueuePosition::Waiting,
        )],
        |_, _| true,
    );
    shared.store.wake();
    fixture::eventually(|| slots.active[&id.get()].worker.is_finished());
    slots.reap(shared).expect("retire");
    let parked = app.task(id).expect("successor");
    assert!(parked.inherited_selection() && parked.rechecking());
    assert_eq!(parked.completion(), Some(crate::Completion::WantedOnly));
    (original, parked)
}

// Step only the retiring session. Without a coordinator its successor
// cannot consume the request or overwrite the report during the open.
fn open_parked(report: impl FnOnce(&Task, Instant) -> Report) -> (Option<ProfileError>, bool) {
    let _sessions = fixture::sessions();
    let (_temp, app, _) = fixture::unscheduled();
    let shared = &app.shared;
    let mut slots = Slots::default();
    let (original, parked) = yield_completed(&app, &mut slots);
    let id = parked.execution().task;
    let now = Instant::now();
    shared.demand.set_time(now);
    let report = report(&original, now);
    shared.parking.set(&parked, report.clone());
    let error = app
        .open_reader(id, FileId::new(1).expect("selected"), Duration::ZERO)
        .err();
    let requested = shared.demand.reader_pending(&parked, now);
    assert_eq!(app.task(id), Ok(parked.clone()));
    assert_eq!(shared.parking.get(&parked), report);
    assert!(!slots.active(id));
    shared.stop();
    shared.playback.join_direct().expect("join any opens");
    shared.announcers.join().expect("announcers");
    finish::certify(shared, &mut slots).expect("no live session");
    (error, requested)
}
