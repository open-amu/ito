//! Measure owner stalls without any engine, network, timer shortening or reused offsets.

#[path = "stall/flush.rs"]
mod flush;

use super::BLOCK;
use flush::Flushes;
use std::{
    fs::File,
    io::{self, Read},
    os::windows::fs::{FileExt, OpenOptionsExt},
    thread,
    time::{Duration, Instant},
};

const PAYLOAD: &str = "payload";
const SHARE: u32 = 3; // FILE_SHARE_READ | FILE_SHARE_WRITE
const MIB: usize = 1 << 20;
const SECOND: u64 = 1_000_000_000;
const WINDOW: u64 = 70 * SECOND;
const INTERVAL: u64 = 30 * SECOND;
const PERIOD: u64 = SECOND / 20;
const DEBT: u64 = SECOND / 500;
type Stamp = [u64; 3];

fn now(epoch: Instant) -> u64 {
    u64::try_from(epoch.elapsed().as_nanos()).expect("clock")
}

// Retain actual call duration and deadline misses. Only summaries are
// printed for the hundreds of thousands of writes in a single arm.
fn stats(mut values: Vec<u64>) -> [u64; 3] {
    values.sort_unstable();
    let rank = |p: usize| values[(values.len() * p).div_ceil(100) - 1];
    [rank(50), rank(95), rank(100)]
}

fn check(bytes: &[u8], first: u64, pattern: &[u8]) {
    let (blocks, tail) = bytes.as_chunks::<BLOCK>();
    assert!(tail.is_empty());
    for (i, block) in blocks.iter().enumerate() {
        assert_eq!(block[..8], (first + i as u64).to_le_bytes());
        assert!(block[8..] == pattern[8..]);
    }
}

fn verify(count: u64, pattern: &[u8]) {
    let mut reader = File::open(PAYLOAD).expect("readback");
    let mut buffer = vec![0; MIB];
    for first in (0..count).step_by(MIB / BLOCK) {
        let size = ((count - first) as usize * BLOCK).min(MIB);
        reader
            .read_exact(&mut buffer[..size])
            .expect("short payload");
        check(&buffer[..size], first, pattern);
    }
    assert_eq!(reader.read(&mut buffer[..1]).expect("end"), 0);
}

fn run_arm(arm: &str, rate: u64) {
    let file = File::options()
        .read(true)
        .write(true)
        .share_mode(SHARE)
        .create_new(true)
        .open(PAYLOAD)
        .expect("fresh file");
    let mut block = [0; BLOCK];
    let mut seed = 0x129d_c001_u32;
    for byte in &mut block {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        *byte = seed as u8;
    }
    let mut buffer = vec![0; MIB];
    let per_second = rate * (MIB / BLOCK) as u64;
    let mut writes = Vec::<Stamp>::with_capacity(70 * per_second as usize);
    let mut reads = Vec::<Stamp>::with_capacity(1400);
    let mut checkpoints = Vec::with_capacity(2);
    let mut next = INTERVAL;
    let mut skipped = 0;
    let mut count = 0_u64;
    let (last, early) = thread::scope(|scope| {
        let mut flushes = Flushes::start(arm, scope);
        let epoch = flushes.clock();
        loop {
            let time = now(epoch);
            let read = PERIOD * (reads.len() as u64 + 1);
            if time >= next && next < WINDOW {
                let times = flushes.checkpoint(&file);
                next = times[2] + INTERVAL;
                checkpoints.push([times[0], times[1], times[2], count]);
                continue;
            }
            // Catch up each missed read even if a checkpoint spanned many periods.
            if time >= read && read < WINDOW && count >= (MIB / BLOCK) as u64 {
                let index = (reads.len() as u64 % 16).min(count / (MIB / BLOCK) as u64 - 1);
                let offset = index * MIB as u64;
                let before = now(epoch);
                assert_eq!(file.seek_read(&mut buffer, offset).expect("read"), MIB);
                reads.push([read, before, now(epoch)]);
                check(&buffer, offset / BLOCK as u64, &block);
                continue;
            }
            if time >= WINDOW {
                break;
            }
            let due = count * SECOND / per_second + skipped;
            if time < due {
                let wake = due
                    .min(if read > time { read } else { next })
                    .min(next)
                    .min(WINDOW);
                thread::sleep(Duration::from_nanos(wake - time));
                continue;
            }
            block[..8].copy_from_slice(&count.to_le_bytes());
            let before = now(epoch);
            assert_eq!(
                file.seek_write(&block, count * BLOCK as u64)
                    .expect("write"),
                BLOCK
            );
            count += 1;
            flushes.written(&file, count * BLOCK as u64);
            writes.push([due, before, now(epoch)]);
            // Keep the first late deadline visible but cap future catch-up to 2 ms.
            skipped += before.saturating_sub(due + DEBT);
        }
        flushes.finish(&file)
    });
    drop(file);
    verify(count, &block);
    let service = stats(writes.iter().map(|s| s[2] - s[1]).collect());
    let wait = stats(writes.iter().map(|s| s[2] - s[0]).collect());
    let longest = writes.iter().max_by_key(|s| s[2] - s[0]).expect("sample");
    let recovery = writes.iter().rfind(|s| s[2] <= WINDOW).expect("write");
    let mut concurrent = 0;
    let mut spans = early.iter().peekable();
    for [_, start, end] in &writes {
        while spans.peek().is_some_and(|span| span[1] <= *start) {
            spans.next();
        }
        if spans.peek().is_some_and(|span| span[0] < *end) {
            concurrent += 1;
        }
    }
    println!(
        r#"{{"arm":"{arm}","rate":{rate},"blocks":{count},"discarded_ns":{skipped},"write_ns":{service:?},"wait_ns":{wait:?},"worst":{longest:?},"recovery":{recovery:?},"overlap":{concurrent},"reads":{reads:?},"checks":{checkpoints:?},"early":{early:?},"end":{last:?}}}"#
    );
}

pub(super) fn run() {
    assert_eq!(std::env::args().len(), 2);
    let mut command = String::new();
    io::stdin().read_line(&mut command).expect("parent");
    let (arm, speed) = command.trim_end().split_once(' ').expect("workload");
    assert!(matches!(arm, "A" | "B" | "C"));
    assert!(matches!(speed, "50" | "150"));
    run_arm(arm, speed.parse().expect("rate"));
}
