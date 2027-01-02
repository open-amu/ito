//! A maximum piece and a maximum metainfo must leave room for the
//! request itself. All proof and transfer memory returns with the pins.

use super::*;
use crate::files::ENVELOPE_TOKENS;
use crate::scheduler::Scheduler;
use ito_engine::playback::{CACHE_BYTES, WINDOW_BYTES};

#[test]
fn an_oversized_index_does_not_displace_a_regular_reader() {
    let scheduler = Scheduler::default();
    let mut wide = Reservation::new(&scheduler);
    let mut narrow = Reservation::new(&scheduler);
    let mut second = Reservation::new(&scheduler);
    let cached = CACHE_BYTES as usize;
    assert_eq!(
        reserve(&mut wide, CACHE_BYTES, ENVELOPE_TOKENS, 16),
        Ok(cached)
    );
    assert_eq!(reserve(&mut narrow, CACHE_BYTES, 1, 16), Ok(cached));
    assert_eq!(scheduler.playback_bytes(), Ok(2 * (cached + 16) + 128));
    assert_eq!(
        reserve(&mut second, CACHE_BYTES, ENVELOPE_TOKENS, 16),
        Err(StoreFailure::Busy)
    );
    drop(wide);
    assert_eq!(scheduler.playback_bytes(), Ok(cached + 16 + 128));
    assert_eq!(
        reserve(&mut second, CACHE_BYTES, ENVELOPE_TOKENS, 16),
        Ok(cached)
    );
    drop(narrow);
    drop(second);
    assert_eq!(scheduler.playback_bytes(), Ok(0));
}

#[test]
fn a_maximum_piece_reserves_only_bounded_proof_and_delivery_buffers() {
    let scheduler = Scheduler::default();
    let mut pins = Reservation::new(&scheduler);
    let size =
        reserve(&mut pins, PIECE_BYTES, ENVELOPE_TOKENS, MAX_METAINFO_BYTES).expect("full layout");
    assert_eq!(size as u64, WINDOW_BYTES);
    let charged = scheduler.playback_bytes().expect("proof and two copies");
    assert!((2 * size..=21 << 20).contains(&charged));
    let mut window = Reservation::new(&scheduler);
    window.resize(size).expect("maximum read");
    let mut another = Reservation::new(&scheduler);
    assert_eq!(
        reserve(
            &mut another,
            PIECE_BYTES,
            ENVELOPE_TOKENS,
            MAX_METAINFO_BYTES
        ),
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
