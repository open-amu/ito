//! Busy is recoverable by cancelling outstanding reads. Invalid deadlines
//! and offsets cannot become valid by draining the queue.

use super::*;

fn pending(piece_length: u64, total: u64) -> Trial {
    let hash_bytes = total.div_ceil(piece_length) * 20;
    let mut metadata = format!(
        "d4:infod6:lengthi{total}e4:name1:x12:piece lengthi{piece_length}e6:pieces{hash_bytes}:"
    )
    .into_bytes();
    // No data is supplied in these cases. Keep all deadlines pending.
    metadata.extend(std::iter::repeat_n(0x77, hash_bytes as usize));
    metadata.extend(b"ee");
    Trial::new(metadata, 64)
}

#[test]
fn the_ninth_piece_waits_for_capacity_but_an_existing_deadline_can_still_change() {
    let t = pending(16384, 9 * 16384);
    let task = t.confirm(&[file(1)]);
    let key = task.confirmed_selection().expect("installed");
    for index in 0..8 {
        let read = request(&t, key, u64::from(index) + 1, index);
        assert_eq!(t.driver.request_piece(read, 1), Ok(()));
    }
    let first = request(&t, key, 1, 0);
    let ninth = request(&t, key, 9, 8);
    assert_eq!(t.driver.request_piece(ninth, 0), Err(StoreFailure::Busy));
    assert_eq!(t.driver.poll_piece(ninth), Err(StoreFailure::StalePlan));
    assert_eq!(t.driver.request_piece(first, i32::MAX as u32), Ok(()));
    assert_eq!(
        t.driver.request_piece(first, i32::MAX as u32 + 1),
        Err(StoreFailure::OutOfRange)
    );
    assert_eq!(t.driver.poll_piece(first), Ok(None));
    t.driver.cancel_piece(first).expect("release slot");
    issue(&t, ninth);
    assert_eq!(t.driver.poll_piece(ninth), Ok(None));
    assert_eq!(t.snapshot(), task);
    t.driver.close().expect("close outstanding reads");
}

#[test]
fn two_full_pieces_leave_no_room_for_one_extra_byte_until_cancellation() {
    let t = pending(4 << 20, (8 << 20) + 1);
    let task = t.confirm(&[file(1)]);
    let key = task.confirmed_selection().expect("installed");
    let first = request(&t, key, 1, 0);
    let second = request(&t, key, 2, 1);
    let tail = request(&t, key, 3, 2);
    issue(&t, first);
    issue(&t, second);
    assert_eq!(t.driver.request_piece(tail, 0), Err(StoreFailure::Busy));
    assert_eq!(t.driver.poll_piece(second), Ok(None));
    t.driver.cancel_piece(first).expect("release four MiB");
    issue(&t, tail);
    assert_eq!(t.driver.poll_piece(tail), Ok(None));
    assert_eq!(t.snapshot(), task);
    t.driver.close().expect("retire");
}
