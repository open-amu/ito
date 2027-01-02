//! A saved last episode must beat even a readable first piece. Hold only
//! the next scan turn so a successful read witnesses an unfinished scan.

use super::*;
use ito_ports::watch::WatchStore;

#[test]
fn reopening_verifies_the_requested_last_episode_before_the_rest_of_the_selection() {
    let (_sessions, temp, host, app) = profile();
    let id = one_finished(&app);
    let paused = pause(&app, id);
    let first = app.files(id).expect("paths")[0]
        .saved_path
        .clone()
        .expect("first payload");
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    // This first piece is on disk but absent from the seal. It must be
    // discovered only when the scan returns to the other 23 episodes.
    fs::write(first, [b'A'; PIECE]).expect("unsealed first piece");
    let (host, app) = reopen(&temp);
    let shared = &app.shared;
    let (entered, ready) = sync_channel(1);
    let (release, wait) = sync_channel(1);
    *shared.before_selection.lock().expect("hold selection") = Some(Box::new(move || {
        entered.send(()).expect("selection");
        wait.recv_timeout(TIMEOUT).expect("request submitted");
    }));
    *shared.hold_recheck.lock().expect("hold next page") = Some((id, 1));
    let version = app.resume(id, Some(paused)).expect("resume");
    ready.recv_timeout(TIMEOUT).expect("writer before recheck");
    let before = app.task(id).expect("before selection");
    let binding = before.writers().bindings().next().expect("new picker");
    assert!(before.rechecking() && before.writers().all_paused());
    request_reader(&app, id, file(COUNT));
    release.send(()).expect("allow first page");
    eventually(|| {
        matches!(
            app.task_view(id).expect("progress").status.activity,
            Activity::Checking(progress) if progress.bytes > 0
        )
    });
    let Activity::Checking(page) = app.task_view(id).expect("held page").status.activity else {
        panic!("scan finished before the reader could play");
    };
    assert_eq!(page.wanted, u64::from(COUNT) * PIECE as u64);
    assert!(page.bytes < page.wanted);
    assert_eq!(driver(&app, id).have(binding, COUNT - 1), Ok(true));
    assert_eq!(driver(&app, id).have(binding, 0), Ok(false));
    let reader = app
        .open_reader(id, file(COUNT), TIMEOUT)
        .expect("verified last");
    read(&reader, 0);
    assert_eq!(
        app.export_reader(id, file(COUNT)).err(),
        Some(ProfileError::ReaderClosed)
    );
    request_reader(&app, id, file(1));
    let held = app.task(id).expect("partial scan");
    assert!(held.rechecking() && held.writers().all_paused());
    assert_eq!(held.checkpoint_serial(), None);
    assert_eq!(held.control_version(), version);
    assert!(!shared.playback.reading_direct(id));
    assert_eq!(app.task_view(id).expect("no transfer").status.traffic, None);
    // End the scan after a verified read, before copying its reply.
    // The durable seal exists but the control to resume has not run.
    // Only retrying the read under the original deadline releases it.
    let worker = handoff::worker(&app, id, false);
    let client = app.clone();
    *worker.before_delivery.lock().expect("delivery") = Some(Box::new(move || {
        let shared = &client.shared;
        *shared.hold_recheck.lock().expect("finish scan") = Some((id, page.wanted + 1));
        shared.store.wake();
        eventually(|| {
            let sealed = client.task(id).expect("sealed");
            sealed.checkpoint_serial().is_some() && sealed.writers().all_paused()
        });
        let owner = Arc::downgrade(shared);
        *shared.before_retry.lock().expect("resume gate") = Some(Box::new(move || {
            let owner = owner.upgrade().expect("active");
            *owner.hold_recheck.lock().expect("resume after seal") = None;
            owner.store.wake();
        }));
    }));
    read(&reader, PIECE as i64 / 2);
    eventually(|| running(&app, id));
    let checked = app.task(id).expect("new seal");
    assert_eq!(checked.execution(), held.execution());
    assert_eq!(checked.control_version(), version);
    assert_eq!(checked.completion(), Some(Incomplete));
    assert_eq!(
        checked.progress().expect("both").verified_bytes(),
        2 * PIECE as u64
    );
    assert_eq!(driver(&app, id).have(binding, 0), Ok(true));
    read(&reader, PIECE as i64 - 31);
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}
