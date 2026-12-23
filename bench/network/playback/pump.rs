//! One host drives the same bounded owner queue throughout measured
//! playback. The scope fences cancellation and joins even after a panic.

use super::transfer::Transfer;
use std::{
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::Instant,
};

struct Stop<'a>(&'a AtomicBool);

impl Drop for Stop<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

pub(super) fn drive(transfer: &mut Transfer<'_>, play: impl FnOnce(&mut Transfer<'_>)) {
    let stop = AtomicBool::new(false);
    let trial = transfer.trial;
    let driver = &trial.driver;
    let binding = trial.binding;
    let start = Instant::now();
    thread::scope(|scope| {
        let work = scope.spawn(|| {
            let mut turns = 0u64;
            let mut total = 0;
            let mut longest = 0;
            while !stop.load(Ordering::Acquire) {
                let turn = Instant::now();
                let sample = driver.pump(binding).expect("host pump");
                assert!(sample.checked && !sample.needs_recheck);
                let elapsed = turn.elapsed().as_nanos();
                turns += 1;
                total += elapsed;
                longest = longest.max(elapsed);
            }
            (turns, total, longest)
        });
        let guard = Stop(&stop);
        play(transfer);
        drop(guard);
        let (turns, total, longest) = work.join().expect("pump thread");
        println!(
            "pump {turns} {total} {longest} {}",
            start.elapsed().as_nanos()
        );
    });
}
