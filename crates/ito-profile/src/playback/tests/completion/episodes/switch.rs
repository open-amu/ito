//! Several requests can share an edge. Changing priority must neither
//! replay that piece nor consume an unexamined part of the ordinary scan.

use super::*;
use ito_ports::watch::WatchStore;

// Two copies of the shared "XYZ" + 16,381 'a' bytes, then "aaatail".
// The empty member b is between the two nonempty parts of piece zero.
const SHARED: &[u8] = b"d4:infod5:filesld6:lengthi3e4:pathl1:aee\
    d6:lengthi0e4:pathl1:bee\
    d6:lengthi16381e4:pathl1:cee\
    d6:lengthi3e4:pathl1:dee\
    d6:lengthi16381e4:pathl1:eee\
    d6:lengthi7e4:pathl1:fee\
    e4:name4:test12:piece lengthi16384e6:pieces60:\
    \x79\x79\x6d\xa8\xc5\xd0\x68\x93\xac\xb6\xe5\x44\xfa\x7a\x6d\x46\x92\x17\x72\x86\
    \x79\x79\x6d\xa8\xc5\xd0\x68\x93\xac\xb6\xe5\x44\xfa\x7a\x6d\x46\x92\x17\x72\x86\
    \xd9\x35\xf5\x68\xee\xfe\xe2\x0e\x89\x1e\xed\x77\x6f\xfc\x0b\x7d\x68\x35\x6c\x3eee";

#[test]
fn changing_the_priority_across_shared_and_empty_members_preserves_the_rest_of_the_scan() {
    let (_sessions, temp, host, app) = profile();
    let torrent = crate::Torrent::parse(SHARED).expect("episodes");
    let id = app
        .add(host_id(), &torrent, AddOptions::default())
        .expect("select")
        .task;
    eventually(|| running(&app, id));
    let files = app.files(id).expect("paths");
    let paused = pause(&app, id);
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    for index in [0, 3] {
        fs::write(files[index].saved_path.as_ref().expect("short"), b"XYZ").expect("short file");
    }
    for index in [2, 4] {
        fs::write(
            files[index].saved_path.as_ref().expect("long"),
            [b'a'; PIECE - 3],
        )
        .expect("long file");
    }
    let (host, app) = reopen(&temp);
    let shared = &app.shared;
    let hold = |bytes| {
        *shared.hold_recheck.lock().expect("gate") = Some((id, bytes));
        shared.store.wake();
    };
    let checked = |bytes| {
        eventually(|| {
            matches!(
                app.task_view(id).expect("progress").status.activity,
                Activity::Checking(progress) if progress.bytes == bytes
            )
        })
    };
    let (entered, ready) = sync_channel(1);
    let (release, wait) = sync_channel(1);
    *shared.before_selection.lock().expect("selection") = Some(Box::new(move || {
        entered.send(()).expect("selection");
        wait.recv_timeout(TIMEOUT).expect("requests submitted");
    }));
    hold(1);
    app.resume(id, Some(paused)).expect("resume");
    ready.recv_timeout(TIMEOUT).expect("new writer");
    let binding = app
        .task(id)
        .expect("new picker")
        .writers()
        .bindings()
        .next()
        .expect("writer");
    request_reader(&app, id, file(1));
    request_reader(&app, id, file(5));
    release.send(()).expect("one page");
    checked(PIECE as u64);
    assert_eq!(driver(&app, id).have(binding, 0), Ok(false));
    assert_eq!(driver(&app, id).have(binding, 1), Ok(true));
    let reader = app
        .open_reader(id, file(4), TIMEOUT)
        .expect("shared leading part");
    {
        use ito_ports::playback::{PieceRequest, PlaybackDriver, ReadId};
        let other = PieceRequest {
            binding,
            selection: app
                .task(id)
                .expect("live")
                .confirmed_selection()
                .expect("readback"),
            file: file(5),
            index: 1,
            read_id: ReadId::new(u64::MAX).expect("unissued"),
            range: None,
        };
        let owner = driver(&app, id);
        assert_eq!(owner.request_piece(other, 0), Err(StoreFailure::StalePlan));
        // A slice cannot borrow even the opened member's authority if
        // the requested bytes belong to its neighbour.
        assert_eq!(
            owner.request_piece(
                PieceRequest {
                    file: file(4),
                    range: Some(ito_domain::ByteRange::new(3, 8).expect("neighbour")),
                    ..other
                },
                0
            ),
            Err(StoreFailure::Unauthorized)
        );
    }
    let adjacent = app
        .open_reader(id, file(5), TIMEOUT)
        .expect("shared trailing part");
    let mut bytes = [0xcc; 3];
    assert_eq!(
        reader.read_at(0, &mut bytes, TIMEOUT),
        Ok(ReadStatus::Ready)
    );
    assert_eq!(bytes, *b"XYZ");
    reader.cancel();
    assert_eq!(
        adjacent.read_at(0, &mut bytes, TIMEOUT),
        Ok(ReadStatus::Ready)
    );
    assert_eq!(bytes, *b"aaa");
    app.open_reader(id, file(2), TIMEOUT)
        .expect("empty")
        .cancel();
    request_reader(&app, id, file(6));
    hold(PIECE as u64 + 7);
    checked(PIECE as u64 + 7);
    assert_eq!(driver(&app, id).have(binding, 0), Ok(false));
    assert_eq!(driver(&app, id).have(binding, 2), Ok(false));
    request_reader(&app, id, file(1));
    hold(2 * PIECE as u64 + 7);
    checked(2 * PIECE as u64 + 7);
    assert_eq!(driver(&app, id).have(binding, 0), Ok(true));
    let first = app
        .open_reader(id, file(1), TIMEOUT)
        .expect("first after switch");
    assert_eq!(first.read_at(0, &mut bytes, TIMEOUT), Ok(ReadStatus::Ready));
    assert_eq!(bytes, *b"XYZ");
    assert!(app.task(id).expect("no seal yet").rechecking());
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    assert_eq!(shared.scheduler.playback_bytes(), Ok(0));
}
