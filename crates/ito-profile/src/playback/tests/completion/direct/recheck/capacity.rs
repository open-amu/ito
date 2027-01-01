//! A direct check must share the media ledger with live playback windows.
//! Do not spawn another owner for each refusal while the budget is held.

use super::*;
use crate::WaitReason;
use ito_runtime::scheduler::PLAYBACK_BYTES;
use std::time::Instant;

#[test]
fn holding_all_delivery_bytes_defers_one_direct_owner_until_a_window_closes() {
    const WINDOW: usize = 8 << 20;
    let (_sessions, temp, host, app) = profile();
    let task = complete(&app);
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    let (host, app) = reopen(&temp);
    // Reserve windows on a live, empty picker. Never poll them.
    let mut data =
        b"d4:infod6:lengthi8388608e4:name1:y12:piece lengthi4194304e6:pieces40:".to_vec();
    data.extend([1; 40]);
    data.extend(b"ee");
    let live = app
        .add(
            crate::fixture::host_id(),
            &crate::Torrent::parse(&data).expect("two pieces"),
            crate::AddOptions::default(),
        )
        .expect("incomplete writer")
        .task;
    eventually(|| running(&app, live));
    let key = app
        .task(live)
        .expect("live")
        .confirmed_selection()
        .expect("key");
    let driver = driver(&app, live);
    let root = app.shared.output(live).expect("root").root;
    let mut owner = app
        .shared
        .files(&root)
        .playback(app.scope, live, key, &*driver)
        .expect("playback");
    let mut leases = Vec::new();
    for _ in 0..PLAYBACK_BYTES / WINDOW {
        let reader = owner
            .open(FileId::new(1).expect("one file"))
            .expect("live lease");
        owner
            .seek(reader, 0, WINDOW as i64, Instant::now() + TIMEOUT)
            .expect("charge");
        leases.push(reader);
    }
    assert_eq!(app.shared.scheduler.playback_bytes(), Ok(PLAYBACK_BYTES));
    let (held, release) = gate(&app);
    let version = app.recheck(task).expect("admit");
    let mut first = None;
    eventually(|| {
        let registrations = app.shared.playback.0.lock().expect("workers");
        if let Some(WorkerSlot::Active(worker)) =
            registrations.get(&task.get()).map(|entry| &entry.worker)
        {
            let wake = first.get_or_insert_with(|| Arc::clone(&worker.wake));
            assert!(Arc::ptr_eq(&worker.wake, wake), "restarted while saturated");
        }
        drop(registrations);
        first.is_some()
            && app.task_view(task).expect("pressure").status.activity
                == Activity::Waiting(WaitReason::Capacity)
    });
    assert_eq!(app.recheck(task), Ok(version));
    assert_eq!(app.shared.scheduler.playback_bytes(), Ok(PLAYBACK_BYTES));
    owner
        .close_reader(leases.pop().expect("one lease"))
        .expect("make room");
    held.recv_timeout(TIMEOUT).expect("pending audit resumed");
    {
        let registrations = app.shared.playback.0.lock().expect("workers");
        let WorkerSlot::Active(worker) = &registrations[&task.get()].worker else {
            panic!("missing direct owner");
        };
        assert!(Arc::ptr_eq(&worker.wake, &first.expect("original worker")));
    }
    let charge = app.shared.scheduler.playback_bytes().expect("charged");
    assert!((PLAYBACK_BYTES - WINDOW + PIECE..PLAYBACK_BYTES).contains(&charge));
    release.send(()).expect("finish");
    let result = finished(&app, task);
    assert_eq!(result.control_version(), version);
    assert_eq!(result.completion(), Some(AllVerified));
    owner.close().expect("windows");
    drop(driver);
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    assert_eq!(app.shared.scheduler.playback_bytes(), Ok(0));
}
