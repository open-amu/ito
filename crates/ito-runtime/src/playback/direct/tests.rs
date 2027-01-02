//! A maximum piece and a maximum metainfo must leave room for the
//! request itself. All proof and transfer memory returns with the pins.

use super::*;
use crate::scheduler::Scheduler;
use ito_engine::playback::{CACHE_BYTES, WINDOW_BYTES};
use ito_ports::files::MAX_SLOTS;

#[test]
fn a_maximum_piece_reserves_only_bounded_proof_and_delivery_buffers() {
    let scheduler = Scheduler::default();
    let mut pins = Reservation::new(&scheduler);
    let size = reserve(&mut pins, PIECE_BYTES, MAX_SLOTS, MAX_METAINFO_BYTES).expect("full layout");
    assert_eq!(size as u64, WINDOW_BYTES);
    let charged = scheduler.playback_bytes().expect("proof and two copies");
    assert!((2 * size..=21 << 20).contains(&charged));
    let mut window = Reservation::new(&scheduler);
    window.resize(size).expect("maximum read");
    let mut another = Reservation::new(&scheduler);
    assert_eq!(
        reserve(&mut another, PIECE_BYTES, MAX_SLOTS, MAX_METAINFO_BYTES),
        Err(StoreFailure::Busy)
    );
    drop(pins);
    assert_eq!(scheduler.playback_bytes(), Ok(size));
    assert_eq!(
        reserve(&mut another, CACHE_BYTES, 1, 16),
        Ok(CACHE_BYTES as usize)
    );
    drop(another);
    drop(window);
    assert_eq!(scheduler.playback_bytes(), Ok(0));
}
