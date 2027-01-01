//! Keep both ends of each measured interval observable. Local trials wait
//! for full verification, while WAN trials start before the first piece.

mod latency;
mod sequential;
mod stream;
mod tickets;

use super::{
    DOWN, UP,
    session::{LENGTH, MIB, Trial, poll},
};
use ito_contracts::Database;
use ito_domain::Task;
use ito_libtorrent::DiskStats;
use ito_ports::control::Progress;
use std::time::Instant;
use tickets::Ticket;

fn signal(stage: &str) {
    println!("{stage}");
    let mut command = String::new();
    std::io::stdin()
        .read_line(&mut command)
        .expect("supervisor");
    assert_eq!(command, "go\n");
}

fn grant(trial: &Trial, task: &Task) {
    trial.driver.start_transfer(task).expect("transfer");
    let status = trial.driver.swarm(trial.binding).expect("encrypted swarm");
    assert_eq!(status.encrypted_peers, 1);
    assert_eq!(
        (status.download_limit, status.upload_limit),
        (Some(DOWN), Some(UP))
    );
    assert!(!status.upload_enabled);
}

fn download(trial: &Trial, task: &Task, length: u64) {
    grant(trial, task);
    poll("download", || {
        let sample = trial.driver.pump(trial.binding).expect("progress");
        assert!(!sample.needs_recheck && sample.network_bytes <= length);
        if !sample.checked || !sample.idle || sample.network_bytes != length {
            return None;
        }
        trial
            .host
            .checkpoints(&trial.driver)
            .completion(trial.binding)
            .expect("piece inventory")
            .all_verified()
            .then_some(())
    });
    // Announce the evidence format before a historical comparison starts.
    signal("verified 2");
}

fn stats(trial: &Trial) -> DiskStats {
    trial
        .driver
        .disk_stats(trial.binding)
        .expect("read counters")
}

// Sample only after a complete interval. Both readers in a concurrent
// pair share the counters, and a same-piece seek includes its cancellation.
// A stats call during Waiting would change the scheduling being measured.
struct Samples<'a> {
    trial: &'a Trial,
    previous: DiskStats,
    tickets: Vec<Ticket>,
    readbacks: Vec<(u64, u64)>,
}

impl<'a> Samples<'a> {
    fn new(trial: &'a Trial, previous: DiskStats) -> Self {
        Self {
            trial,
            previous,
            tickets: Vec::new(),
            readbacks: Vec::new(),
        }
    }

    fn record<const N: usize>(&mut self, tickets: [Ticket; N]) {
        let current = stats(self.trial);
        self.readbacks.push((
            current.inspections - self.previous.inspections,
            current.collections - self.previous.collections,
        ));
        self.previous = current;
        self.tickets.extend(tickets);
    }
}

enum Work {
    Latency(u32),
    Sequential { chunk: usize, window: usize },
}

impl Work {
    fn parse(mode: &str, chunk: usize, rounds: u32) -> Self {
        assert!([64, 128, 256].map(|k| k << 10).contains(&chunk));
        match mode {
            "managed" if (1..=1000).contains(&rounds) => Self::Latency(rounds),
            "hot-managed" if rounds == 100 => Self::Latency(rounds),
            "chunk" if rounds == 1 => Self::Sequential {
                chunk,
                window: chunk,
            },
            "window" if rounds == 1 => Self::Sequential {
                chunk,
                window: 8 << 20,
            },
            _ => panic!("invalid baseline scenario"),
        }
    }
}

pub(super) fn run(mut args: impl Iterator<Item = String>) {
    let width: u32 = args.next().expect("piece").parse().expect("width");
    assert!([16384, MIB, MIB * 4].contains(&width));
    let port = args.next().expect("source").parse().expect("port");
    let magnet = args.next().expect("topic");
    let mode = args.next().expect("pattern");
    if mode == "stream" {
        assert!(args.next().is_none());
        return stream::measure(width, port, magnet);
    }
    let chunk = args.next().expect("chunk").parse().expect("bytes");
    let rounds = args.next().expect("rounds").parse().expect("count");
    assert!(args.next().is_none());
    let work = Work::parse(&mode, chunk, rounds);

    let database = Database::temporary();
    let trial = Trial::open(database.create(), port, magnet, DOWN, UP);
    let length = if mode == "hot-managed" {
        8 * u64::from(width)
    } else {
        LENGTH
    };
    let selected = trial.select_bytes(width, length);
    download(&trial, &selected, length);

    // No pump thread masks waits behind speculative background calls.
    let before = stats(&trial);
    let mut samples = Samples::new(&trial, before);
    let start = Instant::now();
    let release = match work {
        Work::Latency(rounds) => {
            latency::measure(&trial, &selected, width, length, rounds, &mut samples, None)
        }
        Work::Sequential { chunk, window } => {
            sequential::measure(&trial, &selected, chunk, window, &mut samples)
        }
    };
    let elapsed = start.elapsed().as_nanos();
    let after = stats(&trial);
    assert_eq!(
        (before.upload_bytes, before.write_bytes),
        (after.upload_bytes, after.write_bytes)
    );
    assert_eq!(trial.host.scheduler.playback_bytes(), Ok(0));
    signal("measured");
    report(samples, elapsed, release, before, after);
    assert_eq!(trial.control(), Progress::Applied);
    trial.close(4);
    assert_eq!(database.totals().claims, 0);
    drop(database);
    signal("closed");
}

fn report(samples: Samples<'_>, elapsed: u128, release: u128, before: DiskStats, after: DiskStats) {
    for sample in samples.tickets {
        sample.report();
    }
    for (index, (inspections, collections)) in samples.readbacks.into_iter().enumerate() {
        println!("readback {index} {inspections} {collections}");
    }
    println!(
        "managed {elapsed} {release} {} {} {} {} {} {} {} {} {}",
        after.read_requests - before.read_requests,
        after.read_bytes - before.read_bytes,
        after.v1_hashes - before.v1_hashes,
        after.v2_leaf_hashes - before.v2_leaf_hashes,
        after.v2_proof_hashes - before.v2_proof_hashes,
        after.playback_drains - before.playback_drains,
        after.playback_drain_ns - before.playback_drain_ns,
        after.inspections - before.inspections,
        after.collections - before.collections
    );
}
