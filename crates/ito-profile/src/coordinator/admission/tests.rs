//! Time spent probing a parked file group counts against the slot wait.

use super::*;
use crate::fixture;
use std::time::Duration;

#[test]
fn an_open_that_expires_during_file_checks_cannot_start_a_reader_only_session() {
    let (_temp, app, _) = fixture::unscheduled();
    let shared = &app.shared;
    let row = fixture::add(&app, 2);
    let task = app.task(row.task).expect("queued selection");
    let mut slots = Slots::default();
    let at = Instant::now();
    assert!(shared.demand.request_reader(&task, at));
    assert!(
        shared
            .demand
            .reader_pending(&task, at + Duration::from_secs(29))
    );
    shared.demand.set_time(at + Duration::from_secs(30));
    start(&mut slots, shared, &task, true, None).expect("after probe");
    let started = slots.active(row.task);
    shared.stop();
    slots.join(shared).expect("join");
    shared.announcers.join().expect("announcers");
    assert!(!started, "expired reader occupied a session");
    assert_eq!(shared.parking.get(&task), Report::Idle);
    shared.store.close().expect("close");
    shared.lock.cancel_startup().expect("no driver registered");
}
