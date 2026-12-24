//! Both strategies consume identical chunks. Borrowing a larger window
//! still polls the same ticket before handing each subrange to the caller.

use super::{LENGTH, Samples, Task, Ticket, Trial, tickets::*};
use std::time::Instant;

const SPAN: usize = 8 << 20;

pub(super) fn measure(
    trial: &Trial,
    task: &Task,
    chunk: usize,
    window: usize,
    samples: &mut Samples<'_>,
) -> u128 {
    assert!(SPAN.is_multiple_of(window) && window.is_multiple_of(chunk));
    let mut release = 0;
    for base in (0..LENGTH as usize).step_by(SPAN) {
        // Renew leases at the same offsets on both paths. A large number
        // of small seeks must not silently outlive the 30-second reader.
        let mut reads = group(trial, task, &trial.driver);
        let reader = reads.open(file()).expect("reader");
        for offset in (base..base + SPAN).step_by(window) {
            let mut sample = Ticket::new(5, offset, window, Instant::now());
            let request = reads
                .seek(reader, offset as i64, window as i64, deadline())
                .expect("seek");
            for cut in (0..window).step_by(chunk) {
                while !sample.consume(&mut reads, request, cut, chunk) {}
            }
            samples.record([sample]);
            if offset + window == LENGTH as usize {
                release = revoke(trial, task, &mut reads, request);
            }
        }
        reads.close().expect("retire readers");
    }
    release
}
