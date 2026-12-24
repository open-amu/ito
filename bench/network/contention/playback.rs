//! Re-seek a 64 KiB slice of a physically verified piece at 4 Hz.
//! A missing piece is reported separately from timeouts and rejections.

use super::{
    Trial,
    arrival::{self, Arrival, DEADLINE, Outcome, Sample},
};
use ito_domain::{FileId, Selection, Task};
use ito_ports::{checkpoint::CheckpointDriver, store::StoreFailure};
use ito_runtime::{WorkerError, playback::RangeStatus};
use std::time::Instant;

const LENGTH: usize = 64 << 10;

fn read(
    trial: &Trial,
    task: &Task,
    selection: &Selection,
    arrival: &Arrival,
) -> Result<Outcome, WorkerError> {
    let choice = task.confirmed_selection().expect("confirmed");
    // This is an ordinary bounded readback, not a durable checkpoint.
    // The playback API independently verifies the returned bytes.
    let snapshot = trial
        .driver
        .capture(trial.host.history, trial.binding, selection, false)?;
    assert!(!snapshot.needs_recheck);
    let count = snapshot.verified.len();
    let start = arrival.ordinal as usize * 521 % count;
    let Some(piece) = (start..count)
        .chain(0..start)
        .find(|&index| snapshot.verified[index])
    else {
        return Ok(Outcome::NoPiece);
    };
    let width = selection.manifest().piece_length();
    let offset = piece as u64 * width;
    let files = trial.host.files(&trial.root);
    let mut readers = files.playback(
        trial.client.scope,
        task.execution().task,
        choice,
        &trial.driver,
    )?;
    let result = (|| {
        let reader = readers.open(FileId::new(1).expect("file"))?;
        if arrival.due.elapsed() >= DEADLINE {
            return Ok(Outcome::Timeout);
        }
        let ticket = readers.seek(reader, offset as i64, LENGTH as i64, arrival.due + DEADLINE)?;
        let accepted = arrival.due.elapsed().as_nanos();
        loop {
            match readers.poll(ticket)? {
                RangeStatus::Waiting(_) => continue,
                RangeStatus::Ready(bytes) => {
                    assert_eq!(bytes.len(), LENGTH);
                    for (index, word) in bytes.as_chunks::<8>().0.iter().enumerate() {
                        let position = offset / 8 + index as u64 + 1;
                        assert_eq!(
                            *word,
                            position.wrapping_mul(0x9e37_79b9_7f4a_7c15).to_le_bytes()
                        );
                    }
                    return Ok(Outcome::Completed {
                        accepted,
                        pause: false,
                    });
                }
                RangeStatus::TimedOut(_) => return Ok(Outcome::Timeout),
            }
        }
    })();
    readers.close()?;
    result
}

pub(super) fn run(
    trial: &Trial,
    selection: &Selection,
    start: Instant,
    seconds: u32,
) -> Vec<Sample> {
    let task = trial.task();
    arrival::run(start, seconds, 4, |arrival| {
        match read(trial, &task, selection, arrival) {
            Ok(outcome) => outcome,
            Err(WorkerError::Storage(StoreFailure::Busy)) => Outcome::Rejected,
            Err(error) => panic!("playback failed {error:?}"),
        }
    })
}
