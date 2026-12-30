//! A download with a source must get a turn even if nobody opens a reader.
//! Only the slot clock advances. All eight real sessions still have to close.

use super::*;
use crate::{Activity, WaitReason};
use ito_ports::watch::WatchStore;

#[test]
fn eight_stalled_downloads_give_the_ninth_a_turn_without_changing_intent() {
    let (_sessions, _temp, host, app) = profile();
    let advance = |seconds| {
        *app.shared.queue_time.lock().expect("slot clock") = Some(Duration::from_secs(seconds));
        app.shared.store.wake();
    };
    advance(0);
    let mut writers = Vec::new();
    for _ in 0..8 {
        let task = add(&app, 2).task;
        eventually(|| running(&app, task) && published_picker(&app, task).is_some());
        writers.push(app.task(task).expect("first writer"));
        // Only this first session can reach ten minutes on the next jump.
        // No assertion depends on the order of the eight sampler threads.
        if writers.len() == 1 {
            advance(1);
        }
    }
    advance(599);
    let (info, sources) = crate::Metainfo::extract(SINGLE).expect("offline piece");
    let key = || app.request().expect("request");
    let row = app.create(key(), &info, &sources).expect("ninth");
    let ninth = row.task;
    let file = FileId::new(1).expect("payload");
    let accepted = app
        .select(key(), ninth, row.control_version, &[file])
        .expect("select");
    let waiting = |task| {
        app.task_view(task).expect("status").status.activity
            == Activity::Waiting(WaitReason::Capacity)
    };
    eventually(|| waiting(ninth));
    let first = writers[0].execution().task;
    assert_eq!(
        app.task(first).expect("retained").execution(),
        writers[0].execution()
    );
    advance(600);
    eventually(|| running(&app, ninth));
    eventually(|| waiting(first));
    let successor = app.task(first).expect("queued");
    assert_eq!(successor.creation(), Creation::Ready);
    assert_eq!(successor.desired(), Desired::Run);
    assert_eq!(successor.control_version(), writers[0].control_version());
    assert_eq!(successor.progress(), writers[0].progress());
    assert_eq!(
        successor.latest_selection(),
        writers[0].confirmed_selection()
    );
    assert_ne!(successor.execution(), writers[0].execution());
    assert!(successor.needs_full_recheck());
    assert!(!successor.is_released());
    driver(&app, ninth)
        .submit_piece(&app.task(ninth).expect("admitted"), 0, vec![b'A'; PIECE])
        .expect("deliver the missing piece");
    eventually(|| app.task(ninth).expect("sealed").completion() == Some(AllVerified));
    let reader = app
        .open_reader(ninth, file, TIMEOUT)
        .expect("verified file");
    let mut output = [0; PIECE];
    assert_eq!(
        reader.read_at(0, &mut output, TIMEOUT),
        Ok(ReadStatus::Ready)
    );
    assert_eq!(output, [b'A'; PIECE]);
    reader.cancel();
    app.remove(key(), ninth, accepted.control_version)
        .expect("free a slot");
    eventually(|| running(&app, first));
    let resumed = app.task(first).expect("resumed in a free slot");
    assert_eq!(resumed.execution(), successor.execution());
    assert_eq!(resumed.control_version(), successor.control_version());
    assert_eq!(resumed.desired(), Desired::Run);
    for before in &writers[1..] {
        assert_eq!(
            app.task(before.execution().task)
                .expect("same writer")
                .execution(),
            before.execution()
        );
    }
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}
