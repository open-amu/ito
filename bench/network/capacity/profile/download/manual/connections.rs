//! Only the playback arm opens a reader. Both arms wait for requests
//! on every tracker peer and account for every reply through shutdown.

use super::*;
use ito_ports::store::StoreFailure;
use ito_runtime::{WorkerError, playback::RangeStatus};
use std::{fmt::Write as _, io::Write as _};

const PIECE: usize = 256 << 10;
const LENGTH: u64 = 128 << 20;
const BLOCK: usize = 16 << 10;
const PAUSE: Duration = Duration::from_millis(50);

fn release_peers() {
    println!("started");
    std::io::stdout().flush().expect("release peers");
}

pub(super) fn measure(
    host: &Host,
    root: &Root,
    owner: &ito_contracts::Client,
    driver: &Driver,
    binding: Binding,
    playback: bool,
) {
    let media = playback.then(|| {
        let id = binding.attempt.execution.task;
        let task = host.snapshot(owner.scope, id);
        let files = host.files(root);
        let mut readers = files
            .playback(
                owner.scope,
                id,
                task.confirmed_selection().expect("confirmed"),
                driver,
            )
            .expect("playback");
        let reader = readers.open(FileId::new(1).expect("file")).expect("reader");
        (readers, reader)
    });
    let mut waiter = driver.transfer_waiter(binding).expect("one waiter");
    let before = driver.disk_stats(binding).expect("enable counters");
    assert_eq!((before.queued, before.write_bytes), (0, 0));
    sample("armed", Duration::ZERO);
    let mut times = String::new();
    let start = Instant::now();
    let deadline = start + WAIT;
    if let Some((mut readers, reader)) = media {
        let mut released = false;
        for index in 0..24 {
            let offset = index * (5 << 20);
            let begin = Instant::now();
            let ticket = readers
                .seek(reader, offset as i64, PIECE as i64, deadline)
                .expect("seek");
            let delivered = loop {
                assert!(Instant::now() < deadline, "playback stalled");
                match readers.poll(ticket) {
                    Ok(RangeStatus::Ready(bytes)) => {
                        let now = Instant::now();
                        assert_eq!(bytes.len(), PIECE);
                        for (i, block) in bytes.as_chunks::<BLOCK>().0.iter().enumerate() {
                            let number = u32::try_from(offset / BLOCK + i).expect("position");
                            assert!(
                                block
                                    .as_chunks::<4>()
                                    .0
                                    .iter()
                                    .all(|v| *v == number.to_le_bytes())
                            );
                        }
                        break now;
                    }
                    Ok(RangeStatus::Waiting(_)) if !released => {
                        // A seek installs the window. Only the first poll can
                        // submit the demand. Keep all senders gated until then.
                        assert_eq!(index, 0);
                        release_peers();
                        released = true;
                    }
                    Ok(RangeStatus::Waiting(_)) | Err(WorkerError::Storage(StoreFailure::Busy)) => {
                        waiter.wait(Duration::from_millis(1)).expect("media wake");
                    }
                    _ => panic!("playback failed"),
                }
            };
            let at = begin.duration_since(start).as_nanos();
            let wait = delivered.duration_since(begin).as_nanos();
            write!(times, " {offset},{at},{wait}").expect("read clock");
            if index < 23 {
                std::thread::sleep(PAUSE.saturating_sub(delivered.elapsed()));
            }
        }
        readers.close_reader(reader).expect("return reader");
        readers.close().expect("drain media");
    } else {
        release_peers();
    }
    let sent: u64 = input().parse().expect("actual peer payload");
    assert!(sent >= LENGTH && sent.is_multiple_of(BLOCK as u64));
    loop {
        assert!(Instant::now() < deadline, "incomplete transfer");
        let observed = driver.pump(binding).expect("verified transfer");
        assert!(!observed.needs_recheck && observed.loss_epoch == 0);
        assert!(observed.network_bytes <= sent);
        if observed.network_bytes == sent
            && host
                .checkpoints(driver)
                .completion(binding)
                .expect("observe verified pieces")
                .all_verified()
        {
            break;
        }
        waiter
            .wait(Duration::from_millis(25))
            .expect("completion wake");
    }
    let stats = driver.disk_stats(binding).expect("counters");
    assert_eq!(stats.write_bytes, LENGTH);
    // These hashes count only the playback path. The normal picker
    // verifies the whole file independently in both arms above.
    if playback {
        assert!(stats.v1_hashes >= 24);
    } else {
        assert_eq!(stats.v1_hashes, 0);
    }
    println!(
        "verified {sent} {} {} {} {} {} {} {}{times}",
        stats.write_bytes,
        stats.queue_peak,
        stats.jobs,
        stats.queue_ns,
        stats.throttles,
        stats.throttled_ns,
        stats.v1_hashes,
    );
    std::io::stdout().flush().expect("measured");
    assert_eq!(input(), "next");
}
