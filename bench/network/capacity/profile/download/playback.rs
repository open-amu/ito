//! The media clock starts after each verified delivery. A slow call must not
//! grant credit for a burst of subsequent reads or move the completion clock.
//! One scoped observer polls until completion or the trial deadline. Join it
//! before closing the profile. The supervisor reaps the child on pipe failure.

use super::*;
use ito_profile::{PlaybackReader, ProfileError, ReadStatus};
use std::{fmt::Write as _, io::Write as _, thread};

const LENGTH: u64 = 32 << 20;
const BLOCK: usize = 16 << 10;
const BUFFER: usize = 256 << 10;
const CONSUME: Duration = Duration::from_millis(100);

fn matches(block: &[u8; BLOCK], number: usize) -> bool {
    let expected = u32::try_from(number).expect("block").to_le_bytes();
    block
        .as_chunks::<4>()
        .0
        .iter()
        .all(|word| *word == expected)
}

fn read(reader: PlaybackReader, seek: bool, start: Instant) -> String {
    let mut buffer = vec![0xaa; BUFFER];
    // The very first block is all zeros. An untouched buffer must fail.
    assert!(!matches(&buffer.as_chunks::<BLOCK>().0[0], 0));
    let mut offset = 0;
    let mut times = String::new();
    for index in 0..24 {
        if seek {
            offset = match index {
                4 => 16 << 20,
                8 => 4 << 20,
                12 => 28 << 20,
                _ => offset,
            };
        }
        buffer.fill(0xaa);
        let request = Instant::now();
        let status = reader.read_at(offset as i64, &mut buffer, WAIT);
        let delivered = Instant::now();
        assert_eq!(status, Ok(ReadStatus::Ready));
        let at = request.duration_since(start).as_nanos();
        let wait = delivered.duration_since(request).as_nanos();
        write!(times, " {offset},{at},{wait}").expect("read sample");
        for (index, block) in buffer.as_chunks::<BLOCK>().0.iter().enumerate() {
            assert!(matches(block, offset / BLOCK + index));
        }
        offset += BUFFER;
        if index < 23 {
            thread::sleep(CONSUME.saturating_sub(delivered.elapsed()));
        }
    }
    reader.cancel();
    reader.cancel();
    buffer.fill(0xaa);
    assert_eq!(
        reader.read_at(0, &mut buffer, WAIT),
        Err(ProfileError::Cancelled)
    );
    assert!(buffer.iter().all(|byte| *byte == 0xaa));
    times
}

fn verified(owner: &ProfileClient, task: TaskId, start: Instant) -> Duration {
    let deadline = start + WAIT;
    loop {
        let view = owner.task_view(task).expect("completion");
        if view.record.completion().is_some_and(|c| c.all_verified()) {
            return start.elapsed();
        }
        retry(deadline);
    }
}

// The latest traffic sample can still predate the seal. Keep the connection
// open until all transmitted blocks are accounted for, including late copies.
fn received(owner: &ProfileClient, task: TaskId, start: Instant) -> u64 {
    let sent: u64 = input().parse().expect("sender payload");
    assert!((LENGTH..=25 * LENGTH).contains(&sent));
    loop {
        let view = owner.task_view(task).expect("traffic");
        assert!(view.record.completion().is_some_and(|c| c.all_verified()));
        let total = view
            .status
            .sharing
            .totals
            .map_or(0, |t| t.downloaded_bytes());
        assert!(total <= sent, "received extra payload");
        if total == sent {
            let verified = view.status.verified.expect("live verification");
            assert_eq!((verified.bytes, verified.wanted), (LENGTH, LENGTH));
            return total;
        }
        retry(start + WAIT);
    }
}

pub(super) fn measure(owner: &ProfileClient, task: TaskId, arm: &str) {
    let reader = (arm != "control").then(|| {
        owner
            .open_reader(task, FileId::new(1).expect("file"), WAIT)
            .expect("managed reader")
    });
    sample("armed", Duration::ZERO);
    let start = Instant::now();
    let (completion, times) = thread::scope(|scope| {
        let observer = scope.spawn(|| verified(owner, task, start));
        println!("started");
        std::io::stdout().flush().expect("release payload");
        let times = reader.map_or_else(String::new, |r| read(r, arm == "seek", start));
        (observer.join().expect("observer").as_nanos(), times)
    });
    let bytes = received(owner, task, start);
    println!("verified {completion} {bytes}{times}");
    std::io::stdout().flush().expect("results");
    assert_eq!(input(), "next");
}
