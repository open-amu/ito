//! Keep production checkpoint scheduling, observation and verified playback
//! independent. All timestamps use the same monotonic clock in the candidate.

mod layout;
mod playback;
mod writer;

use super::{MIB, RATE, Trial, dispatch::Dispatch, poll};
use ito_contracts::Database;
use ito_libtorrent::LoopbackSwarm;
use ito_ports::checkpoint::{Checkpoint, CheckpointStore};
use ito_runtime::Periodic;
use layout::Layout;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::sync_channel,
    },
    thread,
    time::{Duration, Instant},
};
use writer::Timed;

const TIMEOUT: Duration = Duration::from_secs(165);
type Interval = (Instant, Instant, u64);

struct Stop<'a>(&'a AtomicBool);

impl Drop for Stop<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

fn save(trial: &Trial<Timed>, epoch: Instant) -> (Checkpoint, Instant) {
    let worker = trial.host.checkpoints(&trial.driver);
    let start = Instant::now();
    let Periodic::Captured(saved) = worker.periodic(trial.binding).expect("periodic") else {
        panic!("checkpoint deferred after its deadline");
    };
    let end = Instant::now();
    let Periodic::Deferred(delay) = worker.periodic(trial.binding).expect("cooldown") else {
        panic!("missing checkpoint cooldown");
    };
    let next = Instant::now() + delay;
    let task = trial.task();
    assert_eq!(task.writers().binding_paused(trial.binding), Some(false));
    let stored = trial
        .host
        .store
        .checkpoint(trial.host.history, &task)
        .expect("checkpoint readback");
    assert_eq!(stored.as_ref(), Some(&saved));
    assert!(!saved.needs_recheck() && saved.binding() == trial.binding);
    println!(
        "save {} {} {} {} {}",
        (start - epoch).as_nanos(),
        (end - epoch).as_nanos(),
        saved.serial().get(),
        saved.verified().iter().filter(|&&b| b).count(),
        saved.stats().downloaded_bytes()
    );
    (saved, next)
}

// Sample independently of the host pump. A slow reply is included even
// if the transfer reached full possession while the caller was waiting.
fn samples(trial: &Trial<Timed>, start: Instant, stop: &AtomicBool, length: u64) -> Vec<Interval> {
    let mut rows = Vec::new();
    let mut interval = Duration::from_millis(250);
    while !stop.load(Ordering::Acquire) {
        thread::sleep(interval);
        let before = Instant::now();
        let state = trial.driver.swarm(trial.binding).expect("sample");
        let after = Instant::now();
        assert!(after - start < TIMEOUT);
        assert!(!state.upload_fault && !state.upload_enabled && state.uploaded_bytes == 0);
        assert!(state.encrypted_peers == 0 && state.plaintext_peers <= 1);
        rows.push((before, after, state.accepted_bytes));
        if state.accepted_bytes == length {
            break;
        }
        if state.accepted_bytes >= length - (256 << 20) {
            interval = Duration::from_millis(25);
        }
    }
    rows
}

pub(super) fn run(mut args: impl Iterator<Item = String>) {
    let port: u16 = args.next().expect("seed").parse().expect("port");
    let magnet = args.next().expect("topic");
    let layout = Layout::parse(args);
    let permission = LoopbackSwarm::plaintext(&[port], layout.download, RATE).expect("grant");
    let mut command = String::new();
    std::io::stdin()
        .read_line(&mut command)
        .expect("supervisor");
    assert_eq!(command.trim_end(), "go");

    let epoch = Instant::now();
    let ns = |t: Instant| (t - epoch).as_nanos();
    let database = Database::temporary();
    let (events, disk) = sync_channel(32);
    let (wake, signals) = sync_channel(1);
    let trial = Trial::dispatch(
        database.create(),
        magnet,
        permission,
        &std::env::current_dir().expect("workspace"),
        |host, driver, task, root| {
            let wrap = |files| {
                Timed::new(
                    files,
                    events.clone(),
                    wake.clone(),
                    layout.count,
                    layout.bytes,
                )
            };
            host.delivery(&Dispatch(driver, &wrap))
                .dispatch_files(task, root)
                .expect("dispatch")
        },
    );
    trial.select_files(MIB, layout.count, layout.bytes);
    poll("one idle source", || {
        let state = trial.driver.swarm(trial.binding).expect("swarm");
        assert_eq!(
            (state.download_limit, state.upload_limit),
            (Some(layout.download), Some(RATE))
        );
        assert_eq!((state.accepted_bytes, state.encrypted_peers), (0, 0));
        (state.plaintext_peers == 1).then_some(())
    });
    let (first, mut next) = save(&trial, epoch);
    let selected = trial.task();
    let stop = AtomicBool::new(false);
    let start = Instant::now();
    trial.driver.start_transfer(&selected).expect("transfer");
    let (progress, reads) = thread::scope(|scope| {
        let sampler = scope.spawn(|| samples(&trial, start, &stop, layout.total()));
        let player = scope.spawn(|| playback::run(&trial, first.selection(), &stop, signals));
        let guard = Stop(&stop);
        while !sampler.is_finished() {
            assert!(start.elapsed() < TIMEOUT && !player.is_finished());
            if Instant::now() >= next {
                next = save(&trial, epoch).1;
            }
            let state = trial.driver.pump(trial.binding).expect("pump");
            assert!(!state.needs_recheck && state.loss_epoch == 0 && !state.paused);
        }
        drop(guard);
        (
            sampler.join().expect("samples"),
            player.join().expect("playback"),
        )
    });
    poll("complete", || {
        let state = trial.driver.pump(trial.binding).expect("finish");
        assert!(!state.needs_recheck && state.loss_epoch == 0);
        (state.checked && state.idle).then_some(())
    });
    assert!(
        trial
            .host
            .checkpoints(&trial.driver)
            .completion(trial.binding)
            .expect("verified")
            .all_verified()
    );
    let finish = Instant::now();
    layout.report(&trial, first.selection());
    trial.close(3);
    assert_eq!(database.totals().claims, 0);
    println!("transfer {} {}", ns(start), ns(finish));
    for (kind, before, after, written) in disk.try_iter() {
        println!("{kind} {} {} {written}", ns(before), ns(after));
    }
    for (before, after, verified) in progress {
        println!("sample {} {} {verified}", ns(before), ns(after));
    }
    for row in reads {
        println!(
            "read {} {} {} {} {} {}",
            ns(row.start),
            ns(row.poll),
            ns(row.ready),
            row.wake,
            row.busy,
            row.offset
        );
    }
}
