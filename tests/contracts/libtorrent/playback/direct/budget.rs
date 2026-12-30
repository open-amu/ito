//! A failed admission must release even newly pinned files. Track all
//! direct readers and both tasks through their single profile scheduler.

use super::*;
use ito_ports::files::FileStore;
use ito_runtime::{Files, scheduler::PLAYBACK_BYTES};

// Reuse the directory, scheduler and database. Only one native writer
// exists at a time, and both tasks are already retired before reading.
fn sibling(mut t: Trial) -> Trial {
    t.driver.close().expect("join first");
    let host = &t.host;
    let files = Files::per_task(&*host.store, host.history, &t.root, &host.scheduler);
    let (info, _) =
        ito_libtorrent::sources::Metainfo::extract(&pieces::metadata()).expect("fixture");
    let id = files
        .create_with_metainfo(t.client.create(3, 4, 5), &targets(), info.metainfo_bytes())
        .expect("sibling")
        .task;
    let ready = host.snapshot(t.client.scope, id);
    t.driver = register(host, &ready, info.metainfo_bytes().bytes(), 64);
    (t.binding, t.manifest) = dispatch(host, &t.driver, &t.root, t.client, id);
    t.accept(4, t.choose(&[file(2)]));
    repair::write(&t, 0, &pieces::first());
    repair::write(&t, 1, b"aaatail");
    repair::retire(&t);
    t
}

#[test]
fn one_shared_piece_and_all_unconsumed_windows_must_fit_the_same_exact_profile_budget() {
    const PIECE: usize = 4 << 20;
    const WINDOW: usize = 2 * PIECE;
    // SHA-1 of one 4 MiB piece of v followed by one of w.
    let mut metadata =
        b"d4:infod6:lengthi8388608e4:name1:x12:piece lengthi4194304e6:pieces40:".to_vec();
    metadata.extend(b"\xe3\x69\xab\x04\x46\xf4\xc7\x26\x9c\x08\xf2\xd7\xba\x00\x5c\x3d\x4c\xdb\x37\xb4\
                      \x6d\x21\x90\xd9\x32\x62\x56\xfa\x8a\x9b\x74\x56\xf5\x52\x83\x05\x0e\x33\x41\xd4ee");
    let t = Trial::new(metadata, 64);
    t.confirm(&[file(1)]);
    repair::write(&t, 0, &vec![b'v'; PIECE]);
    repair::write(&t, 1, &vec![b'w'; PIECE]);
    repair::retire(&t);
    let task = t.snapshot();
    let t = sibling(t);
    let second = t.snapshot();
    let base = t
        .host
        .store
        .manifest(t.host.history, second.execution().task)
        .expect("sibling group");
    let totals = t.db.totals();
    let mut playback = direct(&t, &task);
    let first = playback.open(file(1)).expect("one piece cache");
    let scheduler = &t.host.scheduler;
    let cache = scheduler.playback_bytes().expect("retained bytes");
    assert!((PIECE + 1..WINDOW).contains(&cache));
    let mut other = direct(&t, &task);
    assert_eq!(other.open(file(1)), Err(StoreFailure::Busy.into()));
    assert_eq!(scheduler.playback_bytes(), Ok(cache));
    let full = playback
        .seek(first, 0, WINDOW as i64, deadline())
        .expect("8 MiB");
    for _ in 1..7 {
        let reader = playback.open(file(1)).expect("shared proof");
        playback
            .seek(reader, 0, WINDOW as i64, deadline())
            .expect("8 MiB");
    }
    let partial = playback.open(file(1)).expect("partial");
    assert_eq!(scheduler.playback_bytes(), Ok(cache + 7 * WINDOW));
    let remaining = PLAYBACK_BYTES - cache - 7 * WINDOW;
    let tail = playback
        .seek(partial, 0, remaining as i64, deadline())
        .expect("last bytes");
    let extra = playback.open(file(1)).expect("uncharged window");
    assert_eq!(scheduler.playback_bytes(), Ok(PLAYBACK_BYTES));
    assert_eq!(
        playback.seek(extra, 0, 1, deadline()),
        Err(StoreFailure::QuotaExceeded.into())
    );
    assert_eq!(
        playback.seek(partial, 0, remaining as i64 + 1, deadline()),
        Err(StoreFailure::QuotaExceeded.into())
    );
    let mut sibling = direct(&t, &second);
    let held = scheduler.usage().expect("active readers");
    assert_eq!(
        sibling.open(file(2)),
        Err(StoreFailure::QuotaExceeded.into())
    );
    assert_eq!(scheduler.usage(), Ok(held));
    assert_eq!(scheduler.playback_bytes(), Ok(PLAYBACK_BYTES));
    t.root
        .drain(&base)
        .expect("refusal released new pins")
        .close();
    playback.cancel(tail).expect("original survived");
    assert_eq!(scheduler.playback_bytes(), Ok(PLAYBACK_BYTES - remaining));
    sibling.open(file(2)).expect("sibling now fits");
    assert_eq!(t.root.drain(&base).err(), Some(StoreFailure::Busy));
    sibling.close().expect("release sibling");
    assert_eq!(scheduler.playback_bytes(), Ok(PLAYBACK_BYTES - remaining));
    playback
        .seek(extra, 0, remaining as i64, deadline())
        .expect("reuse");
    assert_eq!(scheduler.playback_bytes(), Ok(PLAYBACK_BYTES));
    assert!(matches!(
        playback.poll_owned(full),
        Ok(OwnedRangeStatus::Waiting(_))
    ));
    let Ok(OwnedRangeStatus::Ready(reply)) = playback.poll_owned(full) else {
        panic!("two full pieces");
    };
    assert_eq!(scheduler.playback_bytes(), Ok(PLAYBACK_BYTES));
    playback.close().expect("release pins and windows");
    assert_eq!(scheduler.playback_bytes(), Ok(WINDOW));
    let mut bytes = vec![0xff; WINDOW];
    assert_eq!(
        reply.copy_to(&*t.host.store, &mut bytes),
        Err(StoreFailure::StalePlan.into())
    );
    assert!(bytes.iter().all(|&byte| byte == 0xff));
    assert_eq!(scheduler.playback_bytes(), Ok(0));
    assert_eq!(scheduler.usage(), Ok(Capacity::default()));
    other.open(file(1)).expect("new owner");
    assert_eq!(scheduler.playback_bytes(), Ok(cache));
    other.close().expect("release");
    assert_eq!(scheduler.playback_bytes(), Ok(0));
    assert_eq!(t.db.totals(), totals);
    t.driver.close().expect("join");
    t.root.close();
    t.host.close();
}
