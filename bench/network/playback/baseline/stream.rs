//! One fresh transfer per WAN cycle. Start playback on missing data and
//! distinguish picker prefetches from waits without changing priorities.

use super::tickets::{Group, file};
use super::{Database, LENGTH, Progress, Samples, Trial, grant, latency, report, signal, stats};
use ito_ports::playback::PlaybackDriver;
use ito_runtime::playback::ReaderId;
use std::time::{Duration, Instant};

pub(super) struct Stream {
    opened: Instant,
    held: u32,
}

impl Stream {
    // Hold no live ticket across a renewal. A 30 second lease must have
    // room for the next 20 second request, even on a high-latency link.
    pub(super) fn prepare(
        &mut self,
        trial: &Trial,
        group: &mut Group<'_, impl PlaybackDriver>,
        reader: &mut ReaderId,
        pieces: &[u32],
    ) {
        if self.opened.elapsed() >= Duration::from_secs(8) {
            group.close_reader(*reader).expect("retire idle lease");
            self.opened = Instant::now();
            *reader = group.open(file()).expect("fresh reader");
        }
        for &piece in pieces {
            if trial.driver.have(trial.binding, piece).expect("inventory") {
                self.held |= 1_u32 << piece;
            }
        }
    }
}

pub(super) fn measure(width: u32, port: u16, magnet: String) {
    let database = Database::temporary();
    let trial = Trial::open(database.create(), port, magnet, super::DOWN, super::UP);
    let task = trial.select(width);
    assert_eq!(stats(&trial).write_bytes, 0);
    signal("selected");
    grant(&trial, &task);
    // Exclude the grant and final host pump from playback readback counts.
    let before = stats(&trial);
    let mut samples = Samples::new(&trial, before);
    let started = Instant::now();
    let mut stream = Stream {
        opened: started,
        held: 0,
    };
    let release = latency::measure(
        &trial,
        &task,
        width,
        LENGTH,
        1,
        &mut samples,
        Some(&mut stream),
    );
    let held = stream.held;
    let elapsed = started.elapsed().as_nanos();
    assert_eq!(held & 1, 0, "first frame was cached");
    let after = stats(&trial);
    let progress = trial.driver.pump(trial.binding).expect("network progress");
    assert!(!progress.needs_recheck && progress.checked);
    assert!((4 * u64::from(width)..=LENGTH).contains(&progress.network_bytes));
    // The last pump can service uploads after the measured readbacks.
    let final_stats = stats(&trial);
    assert!(final_stats.inspections > after.inspections);
    assert_eq!(final_stats.upload_bytes, 0);
    assert_eq!(trial.host.scheduler.playback_bytes(), Ok(0));
    signal("measured");
    println!("stream {} {held}", progress.network_bytes);
    report(samples, elapsed, release, before, after);
    assert_eq!(trial.control(), Progress::Applied);
    trial.close(4);
    assert_eq!(database.totals().claims, 0);
    drop(database);
    signal("closed");
}
