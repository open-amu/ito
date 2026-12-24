//! The pipe reader never drives the disk. The explicit pump worker is
//! absent in owner-only mode. Ordinary playback still services its own calls.

use super::{Endpoint, Plan, Trial, arrival, controls, measurements, playback};
use std::{
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::Instant,
};

struct Stop<'a>(&'a AtomicBool);

impl Drop for Stop<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

fn drive(trial: &Trial, stop: &AtomicBool) -> u64 {
    let mut turns = 0;
    while !stop.load(Ordering::Acquire) {
        let observed = trial.driver.pump(trial.binding).expect("host pump");
        assert!(observed.checked && !observed.needs_recheck && observed.loss_epoch == 0);
        turns += 1;
    }
    turns
}

pub(super) fn snapshot(trial: &Trial) {
    let observed = trial
        .driver
        .transfer_snapshot(trial.binding)
        .expect("transfer observation");
    let status = observed.swarm;
    assert!(status.encrypted_peers == 0 && !status.upload_fault);
    println!(
        "snapshot {} {} 0 {} {}",
        status.accepted_bytes,
        status.uploaded_bytes,
        status.plaintext_peers,
        measurements::encode(&observed.disk, &observed.turns)
    );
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
        let host = pump.then(|| scope.spawn(|| drive(trial, &stop)));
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
        drop(guard);
        let turns = host.map_or(0, |join| join.join().expect("host"));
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
        println!("finished {turns} {stop_ns}");
    });
}
