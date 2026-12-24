//! This harness has no test runner. Exercise the mapping before opening
//! a transfer so an invalid layout cannot produce a timing sample.

use super::{BLOCK, CAPACITY, PIECE, Result, Slots, StoreFailure};

const END: u64 = 8 << 30;
const FULL: usize = PIECE as usize;
const SINGLE: usize = BLOCK as usize;

pub(super) fn verify() {
    malformed_ranges_never_reach_the_file();
    only_disjoint_complete_blocks_permit_one_read();
    only_successful_readback_releases_a_slot_at_capacity();
}

fn forbidden(_: u64) -> Result<()> {
    panic!("rejected transfer reached the file")
}

fn at(expected: u64) -> impl FnOnce(u64) -> Result<()> {
    move |physical| {
        assert_eq!(physical, expected);
        Ok(())
    }
}

fn malformed_ranges_never_reach_the_file() {
    let mut slots = Slots::new();
    for (offset, size) in [
        (0, 0),
        (1, SINGLE),
        (0, SINGLE - 1),
        (BLOCK, FULL),
        (END, FULL),
        (u64::MAX - (BLOCK - 1), SINGLE),
        (BLOCK, usize::MAX - (SINGLE - 1)),
    ] {
        assert_eq!(
            slots.write(offset, size, forbidden),
            Err(StoreFailure::OutOfRange)
        );
        assert_eq!(
            slots.read(offset, size, forbidden),
            Err(StoreFailure::OutOfRange)
        );
    }
    assert_eq!(slots.write(0, FULL, at(0)), Ok(()));
    for (offset, size) in [(0, SINGLE), (BLOCK, FULL), (0, FULL - 1)] {
        assert_eq!(
            slots.read(offset, size, forbidden),
            Err(StoreFailure::OutOfRange)
        );
    }
    assert_eq!(slots.read(0, FULL, at(0)), Ok(()));
}

fn only_disjoint_complete_blocks_permit_one_read() {
    let mut slots = Slots::new();
    let missing = Err(StoreFailure::Unavailable);
    let duplicate = Err(StoreFailure::InvalidPlan);
    assert_eq!(slots.read(0, FULL, forbidden), missing);
    assert_eq!(slots.write(0, SINGLE, |_| missing), missing);
    assert_eq!(slots.write(END - BLOCK, SINGLE, at(PIECE - BLOCK)), Ok(()));
    assert_eq!(slots.write(0, SINGLE, at(PIECE)), Ok(()));
    assert_eq!(slots.write(END - BLOCK, SINGLE, forbidden), duplicate);
    assert_eq!(slots.write(END - PIECE, FULL, forbidden), duplicate);
    assert_eq!(slots.read(END - PIECE, FULL, forbidden), missing);
    assert_eq!(slots.write(END - PIECE, FULL - SINGLE, at(0)), Ok(()));
    assert_eq!(slots.read(END - PIECE, FULL, at(0)), Ok(()));
    assert_eq!(slots.write(PIECE, FULL, at(0)), Ok(()));
    assert_eq!(slots.read(END - PIECE, FULL, forbidden), missing);
    assert_eq!(slots.write(END - PIECE, SINGLE, forbidden), duplicate);
    assert_eq!(slots.read(0, FULL, forbidden), missing);
    assert_eq!(slots.read(PIECE, FULL, at(0)), Ok(()));
}

fn only_successful_readback_releases_a_slot_at_capacity() {
    let mut slots = Slots::new();
    let last = END - PIECE;
    assert_eq!(CAPACITY, 128);
    for physical in (0..128_u64 << 20).step_by(FULL) {
        assert_eq!(slots.write(last - physical, FULL, at(physical)), Ok(()));
    }
    let full = Err(StoreFailure::QuotaExceeded);
    assert_eq!(slots.write(0, FULL, forbidden), full);
    let failed = Err(StoreFailure::Unavailable);
    assert_eq!(slots.read(last, FULL, |_| failed), failed);
    assert_eq!(slots.write(0, FULL, forbidden), full);
    assert_eq!(slots.read(last, FULL, at(0)), Ok(()));
    assert_eq!(slots.write(0, FULL, at(0)), Ok(()));
    assert_eq!(slots.write(PIECE, FULL, forbidden), full);
}
