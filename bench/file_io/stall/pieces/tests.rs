//! The file benchmark has no test harness. Check the mapping before any writes.

use super::{BLOCK, BLOCKS, MIB, position, prefixes, shuffled};

pub(super) fn verify() {
    a_partial_piece_can_leave_an_interior_hole_or_end_the_file();
    shuffling_preserves_every_piece_once();
}

fn a_partial_piece_can_leave_an_interior_hole_or_end_the_file() {
    let slots = [2, 0, 3, 1];
    assert_eq!(position(&slots, 0), 2 * MIB as u64);
    assert_eq!(position(&slots, BLOCKS - 1), (3 * MIB - BLOCK) as u64);
    assert_eq!(position(&slots, BLOCKS), 0);
    assert_eq!(
        prefixes(&slots, BLOCKS + 1),
        [(BLOCKS, BLOCK), (0, 0), (0, MIB)]
    );
    assert_eq!(
        prefixes(&slots, 2 * BLOCKS + 1),
        [(BLOCKS, MIB), (0, 0), (0, MIB), (2 * BLOCKS, BLOCK)]
    );
}

fn shuffling_preserves_every_piece_once() {
    assert_eq!(shuffled(4), [3, 2, 0, 1]);
    for count in [3500, 10500] {
        let mut slots = shuffled(count);
        slots.sort_unstable();
        assert!(slots.into_iter().eq(0..count));
    }
}
