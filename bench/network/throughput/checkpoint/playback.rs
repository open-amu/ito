//! Playback has its own wall clock. A blocked owner must not postpone
//! the beginning of a measured read until after a checkpoint returns.

use super::{MIB, Trial, writer::Timed};
use ito_domain::Selection;
use ito_ports::{checkpoint::CheckpointDriver, store::StoreFailure};
use ito_runtime::{WorkerError, playback::RangeStatus};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::Receiver,
    },
    time::{Duration, Instant},
};

const CHUNK: i64 = 64 << 10;

pub(super) struct Read {
    pub(super) start: Instant,
    pub(super) poll: Instant,
    pub(super) ready: Instant,
    pub(super) wake: u64,
    pub(super) busy: usize,
    pub(super) offset: i64,
}

// Observation only. All timed reads still go through the authorized
// playback path and rehash a whole piece before returning any bytes.
fn pieces(trial: &Trial<Timed>, selection: &Selection) -> Vec<i64> {
    super::poll("verified playback range", || {
        let result = trial
            .driver
            .capture(trial.host.history, trial.binding, selection, false);
        let snapshot = match result {
            Err(StoreFailure::Busy) => return None,
            value => value.expect("read picker"),
        };
        assert!(!snapshot.needs_recheck);
        let offsets: Vec<_> = snapshot
            .verified
            .iter()
            .enumerate()
            .filter(|(_, have)| **have)
            .take(16)
            .map(|(i, _)| i as i64 * i64::from(MIB))
            .collect();
        (offsets.len() == 16).then_some(offsets)
    })
}

/// Open at most one reader per represented file (at most 16) before
/// timing seeks. Renew before 30 seconds. Only one poll is active at a time.
/// On stop, finish the read and release the group before writer retirement.
pub(super) fn run(
    trial: &Trial<Timed>,
    selection: &Selection,
    stop: &AtomicBool,
    wake: Receiver<u64>,
) -> Vec<Read> {
    let offsets = pieces(trial, selection);
    // Selection checked equal, piece-aligned payloads in manifest order.
    // Keep all 16 verified pieces even if the first file has fewer.
    let width = selection.manifest().total_bytes() as i64 / selection.files().len() as i64;
    let task = trial.task();
    let files = trial.host.files(&trial.root);
    let mut group = files
        .playback(
            trial.client.scope,
            task.execution().task,
            task.confirmed_selection().expect("selection"),
            &trial.driver,
        )
        .expect("playback");
    let mut rows = Vec::new();
    while !stop.load(Ordering::Acquire) {
        let mut readers = vec![None; selection.files().len()];
        for &offset in &offsets {
            let file = (offset / width) as usize;
            readers[file]
                .get_or_insert_with(|| group.open(selection.files()[file]).expect("reader"));
        }
        let renew = Instant::now() + Duration::from_secs(17);
        while Instant::now() < renew && !stop.load(Ordering::Acquire) {
            let pulse = wake.recv_timeout(Duration::from_millis(100)).unwrap_or(0);
            if stop.load(Ordering::Acquire) {
                break;
            }
            let i = rows.len();
            let offset = offsets[i % offsets.len()] + (i / offsets.len() % 16) as i64 * CHUNK;
            let reader = readers[(offset / width) as usize].expect("open reader");
            let start = Instant::now();
            let deadline = start + Duration::from_secs(5);
            let ticket = group
                .seek(reader, offset % width, CHUNK, deadline)
                .expect("seek");
            let poll = Instant::now();
            let mut busy = 0;
            loop {
                assert!(Instant::now() < deadline, "playback deadline");
                match group.poll(ticket) {
                    Ok(RangeStatus::Waiting(_)) => {}
                    Err(WorkerError::Storage(StoreFailure::Busy)) => {
                        busy += 1;
                        std::thread::yield_now();
                    }
                    Ok(RangeStatus::Ready(bytes)) => {
                        let ready = Instant::now();
                        assert_eq!(bytes.len(), CHUNK as usize);
                        for (index, word) in bytes.as_chunks::<8>().0.iter().enumerate() {
                            let position = offset as u64 / 8 + index as u64 + 1;
                            assert_eq!(
                                *word,
                                position.wrapping_mul(0x9e37_79b9_7f4a_7c15).to_le_bytes()
                            );
                        }
                        rows.push(Read {
                            start,
                            poll,
                            ready,
                            wake: pulse,
                            busy,
                            offset,
                        });
                        break;
                    }
                    Ok(RangeStatus::TimedOut(_)) | Err(_) => panic!("playback did not deliver"),
                }
            }
        }
        for reader in readers.into_iter().flatten() {
            group.close_reader(reader).expect("retire reader");
        }
    }
    group.close().expect("retire playback");
    rows
}
