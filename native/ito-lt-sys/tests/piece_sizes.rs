//! Odd and large pieces use separate process-wide slots from the playback suite.
#![cfg(feature = "native")]

#[path = "playback/trial.rs"]
mod trial;
use ito_lt_sys::NativeError;
use trial::Trial;
const BLOCK: usize = 1 << 14;

#[test]
fn a_single_large_submission_does_not_lose_its_last_disk_blocks() {
    const SIZE: usize = 32 << 20;
    let mut meta =
        format!("d4:infod6:lengthi{SIZE}e4:name1:x12:piece lengthi{SIZE}e6:pieces20:").into_bytes();
    meta.extend([
        37, 252, 136, 171, 200, 35, 188, 9, 232, 24, 154, 152, 161, 118, 9, 135, 58, 110, 106, 101,
    ]);
    meta.extend(b"ee");
    let mut t = Trial::new(&meta, 128);
    t.session.select(&[true]).expect("enable");
    t.settle();
    t.session.submit_piece(0, &vec![b'x'; SIZE]).expect("admit");
    t.settle();
    assert_eq!(t.written, SIZE);
    assert_eq!(t.session.have(0), Ok(true));

    let bytes = t.read_bytes;
    let end = SIZE as u32;
    let cut = Some(end - 4..end);
    t.session.request_read(1, 0, cut.clone(), 0).expect("read");
    assert_eq!(
        t.session.request_read(1, 0, Some(1..2), 1),
        Err(NativeError::Invalid)
    );
    t.settle();
    assert_eq!(t.session.poll_read(1), Ok(Some(b"xxxx".to_vec())));
    assert_eq!(t.read_bytes - bytes, SIZE + BLOCK);
    let bytes = t.read_bytes;
    t.session.request_read(2, 0, Some(1..2), 0).expect("seek");
    t.settle();
    assert_eq!(t.session.poll_read(2), Ok(Some(b"x".to_vec())));
    assert_eq!(t.read_bytes - bytes, BLOCK);
    t.session
        .request_read(3, 0, cut.clone(), 0)
        .expect("cancel");
    t.session.inspect().expect("start the job");
    t.session.cancel_read(3).expect("withdraw");
    t.session.cancel_read(3).expect("duplicate");
    t.settle();
    assert_eq!(t.session.poll_read(3), Err(NativeError::Stale));
    t.session
        .request_read(4, 0, cut.clone(), 0)
        .expect("resume");
    t.settle();
    assert_eq!(t.session.poll_read(4), Ok(Some(b"xxxx".to_vec())));
    t.tamper = true;
    t.session
        .request_read(5, 0, cut, 0)
        .expect("use held proof");
    t.settle();
    assert_eq!(
        t.session.poll_read(5),
        Err(NativeError::PieceRecheckRequired)
    );
    assert_eq!(t.session.have(0), Ok(false));
    t.session.close().expect("join");
}

#[test]
fn odd_v1_pieces_keep_separate_wire_blocks_across_a_piece_boundary() {
    // SHA-1 of x repeated width times, with a second identical piece.
    for (width, digest) in [
        (
            1_usize,
            [
                17, 246, 173, 142, 197, 42, 41, 132, 171, 170, 253, 124, 59, 81, 101, 3, 120, 92,
                32, 114,
            ],
        ),
        (
            16383,
            [
                164, 246, 23, 247, 190, 128, 93, 101, 196, 34, 22, 13, 119, 79, 64, 200, 55, 102,
                155, 112,
            ],
        ),
        (
            16385,
            [
                149, 94, 163, 158, 169, 237, 187, 65, 229, 212, 163, 194, 128, 244, 93, 201, 0,
                226, 175, 37,
            ],
        ),
        (
            4194305,
            [
                48, 105, 131, 159, 198, 12, 29, 202, 97, 31, 203, 122, 77, 78, 85, 104, 7, 132, 92,
                238,
            ],
        ),
    ] {
        let mut meta = format!(
            "d4:infod6:lengthi{}e4:name1:x12:piece lengthi{width}e6:pieces40:",
            width * 2
        )
        .into_bytes();
        meta.extend(digest.repeat(2));
        meta.extend(b"ee");
        let mut t = Trial::new(&meta, 128);
        t.session.select(&[true]).expect("select");
        t.settle();
        let data = vec![b'x'; width];
        for piece in 0..2 {
            t.session.submit_piece(piece, &data).expect("admit");
            t.settle();
            assert_eq!(t.written, width * (piece as usize + 1));
            assert_eq!(t.session.have(piece), Ok(true));
            let end = width as u32;
            let id = u64::from(piece) + 1;
            t.session
                .request_read(id, piece, Some(end - 1..end), 0)
                .expect("read");
            t.settle();
            assert_eq!(t.session.poll_read(id), Ok(Some(vec![b'x'])));
        }
        t.session.close().expect("shutdown");
    }
}
