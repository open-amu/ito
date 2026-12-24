//! A ready ticket supports repeated authorized borrows. A physical seek,
//! including one within the same piece, must obtain a new verified copy.

use super::{session::LENGTH, transfer::Transfer};
use ito_domain::{FileId, SelectionStatus, Task};
use ito_runtime::playback::RangeStatus;
use std::time::{Duration, Instant};

const CHUNK: i64 = 4096;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Pattern {
    Cold,
    Cross,
    Same,
    Resident,
}

const PATTERNS: [Pattern; 4] = [
    Pattern::Cold,
    Pattern::Cross,
    Pattern::Same,
    Pattern::Resident,
];

impl Pattern {
    fn offset(self, anchor: i64, width: i64, seek: bool) -> i64 {
        let jump = if seek { 3 * width } else { 0 };
        match self {
            Self::Cold => anchor + jump,
            Self::Cross => anchor + jump + width - CHUNK / 2,
            Self::Same | Self::Resident => anchor + i64::from(seek) * CHUNK,
        }
    }

    fn expected(self, width: i64) -> u64 {
        match self {
            Self::Cold | Self::Same => width as u64,
            Self::Cross => 2 * width as u64,
            Self::Resident => 0,
        }
    }
}

pub(super) fn check(bytes: &[u8], offset: i64) {
    for (i, byte) in bytes.iter().enumerate() {
        let pos = offset + i as i64;
        assert_eq!(
            *byte,
            ((pos + (pos >> 8) + (pos >> 16) + (pos >> 24)) % 251) as u8
        );
    }
}

fn pair(transfer: &mut Transfer<'_>, task: &Task, width: i64, cycle: u32, pattern: Pattern) {
    let trial = transfer.trial;
    let Some(SelectionStatus::Confirmed(choice)) = task.selection() else {
        panic!("missing selection");
    };
    let anchor = (i64::from(cycle) * 7 % (LENGTH as i64 / width - 4)) * width;
    let files = trial.host.files(&trial.root);
    let mut group = files
        .playback(
            trial.client.scope,
            task.execution().task,
            choice,
            &trial.driver,
        )
        .expect("playback");
    let file = FileId::new(1).expect("file");
    let reader = group.open(file).expect("reader pin");
    let deadline = || Instant::now() + Duration::from_secs(20);
    let resident = (pattern == Pattern::Resident).then(|| {
        let ticket = group
            .seek(reader, anchor, CHUNK * 2, deadline())
            .expect("preload");
        loop {
            match group.poll(ticket).expect("preload poll") {
                RangeStatus::Waiting(_) => continue,
                RangeStatus::Ready(bytes) => {
                    check(&bytes[..CHUNK as usize], anchor);
                    return ticket;
                }
                RangeStatus::TimedOut(_) => panic!("preload timeout"),
            }
        }
    });

    for seek in [false, true] {
        let offset = pattern.offset(anchor, width, seek);
        let offered = transfer.offered();
        let before = transfer.stats();
        let start = Instant::now();
        let ticket = resident.unwrap_or_else(|| {
            group
                .seek(reader, offset, CHUNK, deadline())
                .expect("replace window")
        });
        let mut polls = 0;
        let elapsed = loop {
            polls += 1;
            match group.poll(ticket).expect("playback poll") {
                RangeStatus::Waiting(_) => continue,
                RangeStatus::Ready(bytes) => {
                    let elapsed = start.elapsed().as_nanos();
                    let cut = if resident.is_some() {
                        (offset - anchor) as usize
                    } else {
                        0
                    };
                    check(&bytes[cut..cut + CHUNK as usize], offset);
                    break elapsed;
                }
                RangeStatus::TimedOut(_) => panic!("playback timeout"),
            }
        };
        let after = transfer.stats();
        assert_eq!(
            after.read_bytes - before.read_bytes,
            pattern.expected(width)
        );
        {
            let tag = if cycle > 0 { "sample" } else { "control" };
            println!(
                "{tag} {cycle} {pattern:?} {} {elapsed} {polls} {} {} {} {} {} {} {} {} {} {}",
                u8::from(seek),
                offered.upload_pending,
                after.jobs - before.jobs,
                after.queue_ns - before.queue_ns,
                after.read_bytes - before.read_bytes,
                after.upload_bytes - before.upload_bytes,
                after.upload_hits - before.upload_hits,
                after.upload_misses - before.upload_misses,
                offered.uploaded_bytes,
                after.inspections - before.inspections,
                after.collections - before.collections
            );
        }
    }
    group.close().expect("release the file lease");
}

pub(super) fn measure(
    transfer: &mut Transfer<'_>,
    task: &Task,
    width: u32,
    rounds: std::ops::RangeInclusive<u32>,
) {
    for cycle in rounds {
        for shift in 0..PATTERNS.len() {
            let pattern = PATTERNS[(cycle as usize + shift) % PATTERNS.len()];
            pair(transfer, task, width.into(), cycle, pattern);
        }
    }
}
