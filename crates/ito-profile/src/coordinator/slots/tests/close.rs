//! A close can race removal after the driver registered but before
//! dispatch. Keep the claim until the offline root returns.

use super::*;
use crate::fixture;
use ito_domain::Creation;
use ito_ports::files::FileStore;
use std::fs;

#[test]
fn a_superseded_create_during_close_waits_for_the_original_root_before_release() {
    let _sessions = fixture::sessions();
    let (temp, client, _) = fixture::unscheduled();
    let shared = &client.shared;
    let chosen = fixture::add(&client, 2);
    let task = chosen.task;
    let ready = shared.task(task).expect("ready");
    assert_eq!(ready.creation(), Creation::Ready);
    let store = &*shared.store;
    let claim = store.manifest(store.history(), task).expect("claim");
    let root = temp.path().join("output");
    let moved = temp.path().join("held");

    // Hold the first turn after registration so both the removal and
    // the close request precede the next task read.
    let signal = Arc::new(Signal::new());
    let barrier = signal.heartbeat.lock().expect("hold first turn");
    let owner = shared.clone();
    let running = signal.clone();
    let worker = thread::spawn(move || SessionWorker::run(&owner, task, &running));
    fixture::eventually(|| shared.playback.idle(task) || worker.is_finished());
    assert!(!worker.is_finished());
    assert_eq!(client.task(task), Ok(ready.clone()));
    fs::rename(&root, &moved).expect("move root");
    let request = crate::fixture::next_window(&client);
    let control_version = client
        .remove(task, Some(chosen.control_version))
        .expect("remove");
    let receipt = crate::fixture::receipt(&client, request).expect("removal");
    assert_eq!(receipt.control_version, control_version);
    let removed = client.task(task).expect("removed");
    assert_eq!(removed.creation(), Creation::Superseded);
    assert_eq!(removed.last_attempt(), None);
    assert_eq!(removed.execution(), ready.execution());
    assert_eq!(removed.revision(), receipt.revision);
    assert_eq!(crate::fixture::receipt(&client, request), Some(receipt));
    shared.stop();
    drop(barrier);

    fixture::eventually(|| {
        worker.is_finished()
            || crate::status::reported(shared, &removed) == crate::Activity::Stopping
    });
    let turn = *signal.heartbeat.lock().expect("first turn");
    fixture::eventually(|| {
        worker.is_finished() || *signal.heartbeat.lock().expect("retry") != turn
    });
    let exited = worker.is_finished();
    assert_eq!(shared.task(task), Ok(removed.clone()));
    assert!(store.manifest(store.history(), task) == Ok(claim));
    fs::rename(&moved, &root).expect("restore original root");
    let mut slots = Slots::default();
    let slot = Slot {
        task_id: task,
        signal,
        worker,
    };
    let result = slots.finish(slot, shared, None);
    shared.announcers.join().expect("announcers");
    let after = shared.task(task);
    finish::certify(shared, &mut slots).expect("no writer");
    assert_eq!(result, Ok(()), "unavailable root ended the close");
    assert!(!exited, "session left before the root returned");
    assert_eq!(after, Ok(removed.release().expect("released")));
}
