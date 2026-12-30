//! A direct reader pins shared files and consumes the same delivery pool
//! as every other playback path. A queued reply grants neither right.

use super::*;
use ito_ports::files::FileStore;
use std::io::{Seek, SeekFrom, Write};

fn complete() -> Trial {
    let t = Trial::new(pieces::metadata(), 64);
    t.confirm(&[file(2)]);
    repair::write(&t, 0, &pieces::first());
    repair::write(&t, 1, b"aaatail");
    repair::retire(&t);
    t
}

#[test]
fn an_intent_change_or_reauthorization_withdraws_a_queued_reply_but_keeps_the_group_until_both_readers_close()
 {
    for revoke in [false, true] {
        let t = complete();
        let task = t.snapshot();
        let id = task.execution().task;
        let old = t.client.scope;
        let group = t.host.store.manifest(t.host.history, id).expect("group");
        let mut playback = direct(&t, &task);
        let a = playback.open(file(2)).expect("reader A");
        let cache = t
            .host
            .scheduler
            .playback_bytes()
            .expect("shared proof and piece");
        assert!(cache > WIDTH);
        let b = playback.open(file(2)).expect("reader B");
        assert_eq!(t.host.scheduler.playback_bytes(), Ok(cache));
        let ticket = playback.seek(a, 0, 4, deadline()).expect("prefix");
        let Ok(OwnedRangeStatus::Ready(reply)) = playback.poll_owned(ticket) else {
            panic!("verified queued reply");
        };
        assert_eq!(t.host.scheduler.playback_bytes(), Ok(cache + 4));
        let before = t.db.totals();
        let (current, failure) = if revoke {
            t.host.store.revoke(old.principal).expect("withdraw");
            let fresh = t.host.client(1).scope;
            assert_ne!(old, fresh);
            assert_eq!(t.host.snapshot(fresh, id), task);
            assert_eq!(t.db.totals(), before);
            (fresh, StoreFailure::Unauthorized)
        } else {
            let paused = t
                .host
                .service
                .submit(t.client.pause(3, id, task.control_version()))
                .expect("pause");
            t.host
                .service
                .submit(t.client.resume(4, id, paused.control_version))
                .expect("same intent again");
            let resumed = t.snapshot();
            assert_eq!(resumed.desired(), task.desired());
            assert_eq!(resumed.execution(), task.execution());
            assert_eq!(resumed.revision().get(), task.revision().get() + 2);
            assert_eq!(
                t.db.totals(),
                Totals {
                    operations: before.operations + 2,
                    receipts: before.receipts + 2,
                    events: before.events + 2,
                    ..before
                }
            );
            (old, StoreFailure::StalePlan)
        };
        let mut output = [0xff; 4];
        assert_eq!(
            reply.copy_to(&*t.host.store, &mut output),
            Err(failure.into())
        );
        assert_eq!(output, [0xff; 4]);
        assert_eq!(playback.seek(b, 0, 4, deadline()), Err(failure.into()));
        assert_eq!(t.host.scheduler.playback_bytes(), Ok(cache));
        playback.close_reader(a).expect("close first");
        assert_eq!(t.root.write_handle(&group).err(), Some(StoreFailure::Busy));
        assert_eq!(t.root.drain(&group).err(), Some(StoreFailure::Busy));
        assert_eq!(t.host.scheduler.playback_bytes(), Ok(cache));
        playback.close_reader(b).expect("close last");
        assert_eq!(t.host.scheduler.playback_bytes(), Ok(0));
        t.root
            .write_handle(&group)
            .expect("lock returned")
            .close()
            .expect("close");
        t.root.drain(&group).expect("pins returned").close();
        let key = task.direct_playback().expect("choice");
        assert!(
            t.host
                .store
                .playback_grant(current, id, key, file(2))
                .is_ok()
        );
        playback.close().expect("release");
        t.driver.close().expect("join");
        t.root.close();
        t.host.close();
    }
}

#[test]
fn changing_a_boundary_under_shared_custody_is_detected_before_the_first_read() {
    let t = complete();
    let task = t.snapshot();
    let group = t
        .host
        .store
        .manifest(t.host.history, task.execution().task)
        .expect("group");
    let edge = t.dir.path().join(group.name()).join("edge");
    let mut playback = direct(&t, &task);
    let reader = playback.open(file(2)).expect("shared pins");
    assert_eq!(t.root.write_handle(&group).err(), Some(StoreFailure::Busy));
    #[cfg(windows)]
    {
        let error = fs::remove_file(&edge).expect_err("pin denies delete sharing");
        assert!(matches!(error.raw_os_error(), Some(5 | 32)), "{error}");
    }
    // The writer lock excludes Ito writers. A separate descriptor can
    // still alter bytes in place, including under NTFS read/write sharing.
    let mut external = fs::OpenOptions::new()
        .write(true)
        .open(&edge)
        .expect("external edit");
    external.seek(SeekFrom::End(-1)).expect("tail");
    external.write_all(b"!").expect("overwrite");
    external.sync_all().expect("sync");
    drop(external);
    assert!(fs::read(&edge).expect("changed tail").ends_with(b"tai!"));
    let ticket = playback
        .seek(reader, (WIDTH - 3) as i64, 1, deadline())
        .expect("untouched byte");
    assert_eq!(
        playback.poll(ticket),
        Err(StoreFailure::PieceRecheckRequired { piece_index: 1 }.into())
    );
    assert_eq!(t.snapshot(), task.invalidate_completion().expect("damaged"));
    assert_eq!(t.host.scheduler.playback_bytes(), Ok(0));
    assert_eq!(t.host.scheduler.usage(), Ok(Capacity::default()));
    t.root
        .drain(&group)
        .expect("failed read released pins")
        .close();
    playback.close().expect("release");
    t.driver.close().expect("join");
    t.root.close();
    t.host.close();
}

#[cfg(unix)]
#[test]
fn a_verified_window_cannot_be_lent_again_after_a_member_is_displaced() {
    let t = complete();
    let task = t.snapshot();
    let group = t
        .host
        .store
        .manifest(t.host.history, task.execution().task)
        .expect("group");
    let mut playback = direct(&t, &task);
    let reader = playback.open(file(2)).expect("pins");
    let ticket = playback.seek(reader, 0, 1, deadline()).expect("prefix");
    assert!(matches!(playback.poll(ticket), Ok(RangeStatus::Ready(_))));
    let edge = t.dir.path().join(group.name()).join("edge");
    let away = t.dir.path().join("away");
    fs::rename(&edge, &away).expect("move one member");
    assert_eq!(
        playback.poll(ticket),
        Err(StoreFailure::Unauthorized.into())
    );
    assert_eq!(playback.poll(ticket), Err(StoreFailure::StalePlan.into()));
    assert_eq!(t.snapshot(), task);
    assert_eq!(t.host.scheduler.playback_bytes(), Ok(0));
    fs::rename(away, edge).expect("return member");
    playback.close().expect("release");
    t.driver.close().expect("join");
    t.root.close();
    t.host.close();
}
