//! The pipe reader never drives the disk. The explicit pump worker is
//! absent in owner-only mode. Ordinary playback still services its own calls.

use super::{Endpoint, Plan, Trial, arrival, controls, measurements, playback};
use std::{
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

struct Stop<'a>(&'a AtomicBool);

impl Drop for Stop<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

#[derive(Default)]
struct Service {
    turns: u64,
    notifications: u64,
    timeouts: u64,
    elapsed: Duration,
    peak: Duration,
}

fn drive(trial: &Trial, stop: &AtomicBool, waiting: bool) -> Service {
    let mut service = Service::default();
    let mut waiter = waiting.then(|| {
        trial
            .driver
            .transfer_waiter(trial.binding)
            .expect("single host")
    });
    while !stop.load(Ordering::Acquire) {
        // First inspect after registration. Every later inspection follows
        // exactly one completed wait. Cancellation belongs to the join.
        if service.turns > 0
            && let Some(waiter) = &mut waiter
        {
            let start = Instant::now();
            let notified = waiter.wait(Duration::from_millis(25)).expect("host wait");
            let elapsed = start.elapsed();
            if stop.load(Ordering::Acquire) {
                break;
            }
            if notified {
                service.notifications += 1;
            } else {
                service.timeouts += 1;
            }
            service.elapsed += elapsed;
            service.peak = service.peak.max(elapsed);
        }
        let observed = trial.driver.pump(trial.binding).expect("host pump");
        assert!(observed.checked && !observed.needs_recheck && observed.loss_epoch == 0);
        service.turns += 1;
    }
    service
}

pub(super) fn snapshot(trial: &Trial) {
    let observed = trial
        .driver
        .transfer_snapshot(trial.binding)
        .expect("transfer observation");
    measurements::snapshot(observed);
}

pub(super) fn run(
    trial: &Trial,
    plan: &Plan,
    selection: Option<&ito_domain::Selection>,
    companion: Option<Endpoint>,
    pump: bool,
    command: &mut impl FnMut() -> String,
) {
    let stop = AtomicBool::new(false);
    let start = Instant::now();
    thread::scope(|scope| {
        let host = pump.then(|| scope.spawn(|| drive(trial, &stop, plan.waiting)));
        let guard = Stop(&stop);
        let reads = plan.playback.then(|| {
            scope.spawn(|| playback::run(trial, selection.expect("duplex"), start, plan.seconds))
        });
        let controls = companion.map(|endpoint| {
            scope.spawn(move || controls::run(trial, endpoint, start, plan.seconds))
        });
        println!("active");
        loop {
            match command().as_str() {
                "snapshot" => snapshot(trial),
                "finish" => break,
                _ => panic!("unknown measurement request"),
            }
        }
        let stopping = Instant::now();
        drop(guard);
        let service = host.map_or_else(Service::default, |join| join.join().expect("host"));
        let join_ns = stopping.elapsed().as_nanos();
        let final_state = trial.driver.swarm(trial.binding).expect("end");
        assert_eq!(final_state.upload_enabled, plan.duplex);
        assert_eq!(final_state.encrypted_peers, 0);
        assert!(!final_state.upload_fault);
        if let Some(join) = reads {
            arrival::save("reads.dat", join.join().expect("play"));
        }
        let mut stop_ns = 0;
        if let Some(join) = controls {
            let (peer, rows) = join.join().expect("control");
            arrival::save("controls.dat", rows);
            stop_ns = peer.stop(&trial.host, trial.client, 300_000, &trial.root);
        }
        if plan.waiting {
            println!(
                "finished {} {stop_ns} {} {} {} {} {join_ns}",
                service.turns,
                service.notifications,
                service.timeouts,
                service.elapsed.as_nanos(),
                service.peak.as_nanos()
            );
        } else {
            println!("finished {} {stop_ns}", service.turns);
        }
    });
}
