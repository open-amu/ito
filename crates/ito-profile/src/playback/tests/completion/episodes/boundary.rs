//! The first episode shares its only piece with an unfinished neighbour.
//! Missing suffixes are normal. Corrupting the shared prefix is different.

use super::*;

// File one is "XYZ", file two is 16,384 'a' bytes and "tail". The second
// piece ("aaatail") has never been downloaded.
const SHARED: &[u8] = b"d4:infod5:filesld6:lengthi3e4:pathl1:aee\
    d6:lengthi16388e4:pathl1:beee4:name4:test12:piece lengthi16384e6:pieces40:\
    \x79\x79\x6d\xa8\xc5\xd0\x68\x93\xac\xb6\xe5\x44\xfa\x7a\x6d\x46\x92\x17\x72\x86\
    \xd9\x35\xf5\x68\xee\xfe\xe2\x0e\x89\x1e\xed\x77\x6f\xfc\x0b\x7d\x68\x35\x6c\x3eee";

#[test]
fn a_shared_piece_needs_its_verified_neighbour_but_not_the_missing_next_piece() {
    let (_sessions, temp, host, app) = profile();
    let torrent = crate::Torrent::parse(SHARED).expect("two episodes");
    let id = app
        .add(host_id(), &torrent, AddOptions::default())
        .expect("both")
        .task;
    eventually(|| running(&app, id));
    let paths = app.files(id).expect("files");
    let first = paths[0].saved_path.as_ref().expect("first");
    let second = paths[1].saved_path.as_ref().expect("second");
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    fs::write(first, b"XYZ").expect("first episode");
    let mut prefix = vec![b'a'; PIECE - 3];
    fs::write(second, &prefix).expect("only the shared bytes");
    let (host, app) = reopen(&temp);
    eventually(|| running(&app, id));
    let files = app.files(id).expect("verified bytes");
    assert_eq!(files[0].verified_bytes, Some(3));
    assert_eq!(files[1].verified_bytes, Some((PIECE - 3) as u64));
    let paused = pause(&app, id);
    let reader = app.open_reader(id, file(1), TIMEOUT).expect("first");
    assert!(app.shared.playback.reading_direct(id));
    let parked = app.task(id).expect("retired");
    assert_eq!(parked.completion(), Some(Incomplete));
    assert_eq!(parked.control_version(), paused);
    refuse_incomplete(&app, id, file(2));
    let mut bytes = [0xcc; 3];
    assert_eq!(
        reader.read_at(0, &mut bytes, TIMEOUT),
        Ok(ReadStatus::Ready)
    );
    assert_eq!(bytes, *b"XYZ");
    assert_eq!(app.task(id), Ok(parked.clone()));
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));

    prefix[PIECE - 4] ^= 1;
    fs::write(second, prefix).expect("corrupt last byte of shared piece");
    let (host, app) = reopen(&temp);
    let reader = app.open_reader(id, file(1), TIMEOUT).expect("new audit");
    bytes.fill(0xcc);
    assert_eq!(
        reader.read_at(0, &mut bytes, TIMEOUT),
        Err(ProfileError::Storage(StoreFailure::PieceRecheckRequired {
            piece_index: 0
        }))
    );
    assert_eq!(bytes, [0xcc; 3]);
    let damaged = app.task(id).expect("withdrawn");
    assert_eq!(damaged.revision().get(), parked.revision().get() + 1);
    assert_eq!(damaged.control_version(), paused);
    assert_eq!(damaged.desired(), Desired::Paused);
    assert_eq!(damaged.completion(), None);
    assert!(damaged.writers().is_empty());
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}
