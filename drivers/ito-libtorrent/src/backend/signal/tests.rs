//! A raised flag outlives a refused offer, and the signal never keeps the
//! owner's channel alive after the driver has gone.

use super::{DiskSignal, Poke};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

#[derive(Default)]
struct Offers(AtomicUsize);

impl Poke for Offers {
    fn poke(&self) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

#[test]
fn every_raise_sets_the_flag_and_offers_the_owner_a_turn() {
    let owner = Arc::new(Offers::default());
    let signal = DiskSignal::new(&owner);
    assert!(!signal.raised() && !signal.take());
    signal.raise();
    signal.raise();
    assert_eq!(owner.0.load(Ordering::Relaxed), 2);
    assert!(signal.raised());
    assert!(signal.take());
    assert!(!signal.raised() && !signal.take());
}

#[test]
fn a_closed_driver_is_never_kept_alive_by_its_signal() {
    let owner = Arc::new(Offers::default());
    let signal = DiskSignal::new(&owner);
    let gone = Arc::downgrade(&owner);
    drop(owner);
    assert!(gone.upgrade().is_none(), "signal retained the owner");
    signal.raise();
    assert!(signal.take(), "flag lost without an owner");
}
