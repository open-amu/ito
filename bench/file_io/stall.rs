//! Measure owner stalls without any engine, network, timer shortening or reused offsets.

#[path = "stall/flush.rs"]
mod flush;
#[path = "stall/pieces.rs"]
mod pieces;
#[path = "stall/tests.rs"]
mod tests;

use super::BLOCK;
use flush::Flushes;
use pieces::Pieces;
use std::{
    io,
    os::windows::fs::FileExt,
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

#[derive(Debug, PartialEq)]
enum Workload {
    Append,
    Scattered,
    Batch(u64),
}

fn parse(line: &str) -> Option<(&str, u64, Workload)> {
    let mut fields = line.splitn(3, ' ');
    let arm = fields.next()?;
    let rate = match fields.next()? {
        "50" => 50,
        "150" => 150,
        _ => return None,
    };
    let workload = match (arm, fields.next()) {
        ("A" | "B" | "C", None) => Workload::Append,
        ("A" | "B", Some("scattered")) => Workload::Scattered,
        ("B", Some("scattered 128")) => Workload::Batch(128),
        ("B", Some("scattered 32")) => Workload::Batch(32),
        ("B", Some("scattered 8")) => Workload::Batch(8),
        _ => return None,
    };
    Some((arm, rate, workload))
}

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

fn run_arm(arm: &str, rate: u64, workload: Workload) {
    let (scattered, batch_mib) = match workload {
        Workload::Append => (false, None),
        Workload::Scattered => (true, None),
        Workload::Batch(mib) => (true, Some(mib)),
    };
    let pieces = Pieces::new(rate, scattered);
    let file = pieces.create();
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
        let mut flushes = Flushes::start(arm, batch_mib.unwrap_or(128), scope, &pieces, &file);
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
                // Cycle through the first complete arrivals, never through holes.
                let first = index * (MIB / BLOCK) as u64;
                let offset = pieces.offset(first);
                let before = now(epoch);
                assert_eq!(file.seek_read(&mut buffer, offset).expect("read"), MIB);
                reads.push([read, before, now(epoch)]);
                check(&buffer, first, &block);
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
            let offset = pieces.offset(count);
            let before = now(epoch);
            assert_eq!(file.seek_write(&block, offset).expect("write"), BLOCK);
            count += 1;
            flushes.written(&file, count * BLOCK as u64);
            writes.push([due, before, now(epoch)]);
            // Keep the first late deadline visible but cap future catch-up to 2 ms.
            skipped += before.saturating_sub(due + DEBT);
        }
        flushes.finish(&file)
    });
    drop(file);
    let layout = pieces.verify(count, &block);
    let batch = batch_mib.map_or_else(String::new, |mib| format!(r#","batch_mib":{mib}"#));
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
        r#"{{"arm":"{arm}","rate":{rate},"blocks":{count}{layout}{batch},"discarded_ns":{skipped},"write_ns":{service:?},"wait_ns":{wait:?},"worst":{longest:?},"recovery":{recovery:?},"overlap":{concurrent},"reads":{reads:?},"checks":{checkpoints:?},"early":{early:?},"end":{last:?}}}"#
    );
}

pub(super) fn run() {
    assert_eq!(std::env::args().len(), 2);
    let mut command = String::new();
    io::stdin().read_line(&mut command).expect("parent");
    let (arm, rate, workload) = parse(command.trim_end()).expect("workload");
    tests::verify();
    run_arm(arm, rate, workload);
}
