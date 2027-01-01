//! A reader waiting through a long recheck must get a fresh opportunity
//! to open, even when the next download already needs its session.

use super::*;
use crate::{Activity, WaitReason};
use ito_domain::SelectionStatus;
use ito_ports::{control::Progress, watch::WatchStore};
use ito_runtime::Controls;
use std::time::Instant;

#[test]
fn a_long_recheck_keeps_reporting_busy_until_the_reader_can_open() {
    long_recheck(false, true);
}

#[test]
fn a_waiting_ninth_task_cannot_displace_a_reader_after_a_long_recheck() {
    long_recheck(true, true);
}

#[test]
fn thirty_seconds_after_recheck_an_abandoned_request_yields_to_the_ninth_task() {
    long_recheck(true, false);
}

#[test]
fn granting_a_lease_consumes_demand_before_the_client_handles_the_reply() {
    let (_sessions, _temp, host, app) = profile();
    let task = complete(&app);
    let current = app.task(task).expect("live");
    let group = Group {
        direct: false,
        task,
        scope: app.scope,
        control_version: current.control_version(),
        selection: current.confirmed_selection().expect("confirmed"),
    };
    let shared = &app.shared;
    assert!(shared.demand.request_reader(&current, Instant::now()));
    let reply = shared
        .playback
        .enqueue(
            shared,
            group,
            ReaderFile::Playback(FileId::new(1).expect("file")),
            Instant::now() + TIMEOUT,
            None,
        )
        .expect("enqueue");
    let reader = reply
        .result
        .recv_timeout(TIMEOUT)
        .expect("reply")
        .expect("lease");
    assert!(!shared.demand.reader_pending(&current, Instant::now()));
    drop(reader);
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}

fn long_recheck(pressure: bool, open: bool) {
    let (_sessions, temp, host, app) = profile();
    let task = complete(&app);
    let file = FileId::new(1).expect("one file");
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    let (host, app) = reopen(&temp);
    let shared = &app.shared;
    if pressure {
        for _ in 1..crate::SESSIONS.get() {
            let active = add(&app, 2).task;
            eventually(|| running(&app, active));
        }
    }
    let queued = app.task(task).expect("parked");
    assert_eq!(queued.creation(), Creation::Ready);
    let start = Instant::now();
    shared.demand.set_time(start);
    let (ready, scheduled) = sync_channel(0);
    let (resume, blocked) = sync_channel(0);
    *shared.before_selection.lock().expect("gate") = Some(Box::new(move || {
        ready.send(()).expect("selection");
        blocked.recv_timeout(TIMEOUT).expect("resume");
    }));
    crate::fixture::request_writer(&app, task);
    scheduled.recv_timeout(TIMEOUT).expect("admitted");
    // Confirm the inherited choice before blocking the scan. Otherwise
    // an unconfirmed selection alone could explain a refused open.
    {
        let current = app.task(task).expect("live");
        let binding = current.writers().bindings().next().expect("binding");
        let store = &*shared.store;
        let owner = driver(&app, task);
        let controls = Controls::new(store, store.history(), &*owner, &shared.scheduler);
        assert_eq!(
            controls.drive_selection(binding, &*shared.output(task).expect("root").root),
            Ok(Progress::Uncertain)
        );
        eventually(|| controls.drive(binding) == Ok(Progress::Applied));
    }
    let checking = app.task(task).expect("checking");
    assert!(matches!(
        checking.selection(),
        Some(SelectionStatus::Confirmed(_))
    ));
    assert!(checking.rechecking() && checking.writers().all_paused());
    assert_eq!(checking.execution(), queued.execution());
    let ninth = pressure.then(|| {
        let waiting = add(&app, 2).task;
        eventually(|| {
            app.task_view(waiting).expect("ninth").status.activity
                == Activity::Waiting(WaitReason::Capacity)
        });
        waiting
    });
    let end = start + Duration::from_secs(600);
    shared.demand.set_time(end);
    let refused = if pressure {
        None
    } else {
        app.open_reader(task, file, Duration::ZERO).err()
    };
    resume.send(()).expect("continue");
    if !pressure {
        assert_eq!(refused, Some(ProfileError::Storage(StoreFailure::Busy)));
    }
    // Keep the clock fixed until the worker has observed the resume.
    eventually(|| running(&app, task) && published_picker(&app, task).is_some());
    let checked = app.task(task).expect("verified");
    assert_eq!(checked.execution(), queued.execution());
    assert_eq!(checked.control_version(), queued.control_version());
    assert_eq!(checked.completion(), Some(AllVerified));

    let last = end + Duration::from_secs(29);
    shared.demand.set_time(last);
    assert!(shared.demand.reader_pending(&checked, last));
    if let Some(waiting) = ninth {
        assert_eq!(
            app.task_view(waiting).expect("waiting").status.activity,
            Activity::Waiting(WaitReason::Capacity)
        );
    }
    if open {
        let reader = app
            .open_reader(task, file, Duration::from_secs(10))
            .expect("reader after recheck");
        assert!(!shared.demand.reader_pending(&checked, last));
        let mut bytes = [0; PIECE];
        assert_eq!(
            reader.read_at(0, &mut bytes, TIMEOUT),
            Ok(ReadStatus::Ready)
        );
        assert_eq!(bytes, [b'A'; PIECE]);
        if pressure {
            eventually(|| app.task(task).expect("yielded").direct_playback().is_some());
            bytes.fill(0);
            assert_eq!(
                reader.read_at(0, &mut bytes, TIMEOUT),
                Ok(ReadStatus::Ready)
            );
            assert_eq!(bytes, [b'A'; PIECE]);
        } else {
            assert_eq!(
                app.task(task).expect("same picker").execution(),
                checked.execution()
            );
        }
        reader.cancel();
    } else {
        let expired = end + Duration::from_secs(30);
        shared.demand.set_time(expired);
        assert!(!shared.demand.reader_pending(&checked, expired));
    }
    if let Some(waiting) = ninth {
        shared.store.wake();
        eventually(|| running(&app, waiting));
        let parked = app.task(task).expect("yielded");
        assert_ne!(parked.execution(), checked.execution());
        assert_eq!(parked.completion(), Some(AllVerified));
    }
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}

#[test]
fn one_open_waits_for_the_parked_task_to_confirm_recheck_and_resume() {
    let (_sessions, temp, host, app) = profile();
    let task = complete(&app);
    let file = FileId::new(1).expect("one file");
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    let (host, app) = reopen(&temp);
    let (entered, scheduled) = sync_channel(1);
    let (release, hold) = sync_channel(1);
    *app.shared.before_selection.lock().expect("gate") = Some(Box::new(move || {
        entered.send(()).expect("started");
        hold.recv_timeout(TIMEOUT).expect("continue");
    }));
    thread::scope(|scope| {
        crate::fixture::request_writer(&app, task);
        scheduled
            .recv_timeout(TIMEOUT)
            .expect("reader requested recheck");
        let opening = scope.spawn(|| app.open_reader(task, file, TIMEOUT));
        let checking = app.task(task).expect("checking");
        assert!(checking.rechecking());
        assert!(!opening.is_finished());
        release.send(()).expect("continue");
        let reader = opening.join().expect("caller").expect("reader");
        assert!(running(&app, task));
        let mut output = [9];
        assert_eq!(
            reader.read_at(0, &mut output, TIMEOUT),
            Ok(ReadStatus::Ready)
        );
        assert_eq!(output, *b"A");
    });
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}
