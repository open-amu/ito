//! Match the native reference's first, distant, concurrent and cancelled
//! reads. Hold the poll after real submission to race a same-piece seek.

use super::{Samples, Task, Ticket, Trial, tickets::*};
use ito_domain::Session;
use ito_fs::WriteHandle;
use ito_libtorrent::Libtorrent;
use ito_ports::{
    playback::{PieceRequest, PlaybackDriver},
    session::DriverSession,
    store::StoreFailure,
};
use ito_runtime::playback::{RangeStatus, ReaderId};
use std::{cell::Cell, time::Instant};

const BLOCK: usize = 4096;

// Prevent the first poll in the cancellation pair from consuming a fast
// reply. The real driver owns every read and receives every cancellation.
struct Fence<'a> {
    driver: &'a Libtorrent<WriteHandle>,
    withheld: Cell<bool>,
    submitted: Cell<bool>,
}

impl DriverSession for Fence<'_> {
    fn session(&self) -> Session {
        self.driver.session()
    }
}

impl PlaybackDriver for Fence<'_> {
    fn request_piece(&self, request: PieceRequest, deadline_ms: u32) -> Result<(), StoreFailure> {
        self.driver.request_piece(request, deadline_ms)?;
        self.submitted.set(true);
        Ok(())
    }

    fn poll_piece(&self, request: PieceRequest) -> Result<Option<Vec<u8>>, StoreFailure> {
        if self.withheld.get() {
            return Ok(None);
        }
        self.driver.poll_piece(request)
    }

    fn cancel_piece(&self, request: PieceRequest) -> Result<(), StoreFailure> {
        self.driver.cancel_piece(request)
    }
}

fn dual(
    reads: &mut Group<'_, Fence<'_>>,
    reader: ReaderId,
    left: usize,
    right: usize,
    samples: &mut Samples<'_>,
) {
    let second = reads.open(file()).expect("second reader");
    let start = Instant::now();
    let mut a = Ticket::new(2, left, BLOCK, start);
    let mut b = Ticket::new(3, right, BLOCK, start);
    let one = reads
        .seek(reader, left as i64, BLOCK as i64, deadline())
        .expect("first");
    let two = reads
        .seek(second, right as i64, BLOCK as i64, deadline())
        .expect("second");
    let (mut first, mut last) = (false, false);
    while !(first && last) {
        first = first || a.consume(reads, one, 0, BLOCK);
        last = last || b.consume(reads, two, 0, BLOCK);
    }
    samples.record([a, b]);
    reads.close_reader(second).expect("retire second reader");
}

pub(super) fn measure(
    trial: &Trial,
    task: &Task,
    width: u32,
    length: u64,
    rounds: u32,
    samples: &mut Samples<'_>,
    mut stream: Option<&mut super::stream::Stream>,
) -> u128 {
    let fence = Fence {
        driver: &trial.driver,
        withheld: Cell::new(false),
        submitted: Cell::new(false),
    };
    let width = width as usize;
    let mut release = 0;
    for cycle in 0..rounds {
        let base = (cycle as usize * 7 % (length as usize / width - 4)) * width;
        let mut reads = group(trial, task, &fence);
        let mut reader = reads.open(file()).expect("first reader");
        for (pattern, offset) in [(0, base), (1, base + 3 * width)] {
            if let Some(live) = stream.as_deref_mut() {
                live.prepare(trial, &mut reads, &mut reader, &[(offset / width) as u32]);
            }
            let mut sample = Ticket::new(pattern, offset, BLOCK, Instant::now());
            let ticket = reads
                .seek(reader, offset as i64, BLOCK as i64, deadline())
                .expect("play");
            while !sample.consume(&mut reads, ticket, 0, BLOCK) {}
            samples.record([sample]);
        }
        if let Some(live) = stream.as_deref_mut() {
            live.prepare(trial, &mut reads, &mut reader, &[1, 2]);
        }
        dual(&mut reads, reader, base + width, base + 2 * width, samples);

        if let Some(live) = stream.as_deref_mut() {
            live.prepare(trial, &mut reads, &mut reader, &[]);
        }
        // Fence the previous reply's buffer rotation before staging the
        // cancellation. Otherwise the new request may still be waiting
        // for a buffer and cancelling it would race no disk read.
        assert!(
            trial
                .driver
                .have(trial.binding, (base / width) as u32)
                .expect("held cancellation target")
        );
        let drains = samples.previous.playback_drains;
        fence.submitted.set(false);
        fence.withheld.set(true);
        let old = reads
            .seek(reader, base as i64, BLOCK as i64, deadline())
            .expect("retiring seek");
        while !fence.submitted.get() {
            assert!(matches!(reads.poll(old), Ok(RangeStatus::Waiting(_))));
        }
        fence.withheld.set(false);
        let mut replacement = Ticket::new(4, base + BLOCK, BLOCK, Instant::now());
        let new = reads
            .seek(reader, (base + BLOCK) as i64, BLOCK as i64, deadline())
            .expect("jump");
        stale(&mut reads, old);
        while !replacement.consume(&mut reads, new, 0, BLOCK) {}
        stale(&mut reads, old);
        samples.record([replacement]);
        assert_eq!(samples.previous.playback_drains - drains, 1);
        if cycle + 1 == rounds {
            release = revoke(trial, task, &mut reads, new);
        }
        reads.close().expect("close readers");
    }
    release
}
