//! Verification and preemption require separate fresh groups. Both pass
//! through the same dispatch path and independently prove claim release.

use crate::{Scenario, Stage, TIMEOUT, fixture::Trial, gate};
use ito_contracts::Database;
use ito_domain::SelectionStatus;
use ito_libtorrent::DriverError;
use ito_ports::{acceptance::EngineService, control::Progress};
use std::{thread, time::Instant};

pub(super) fn measure(scenario: Scenario) {
    let (elapsed, _, _) = trial(scenario, Stage::Complete);
    let interrupt = if scenario.retained_percent == 0 {
        Stage::Reset
    } else {
        Stage::Recheck
    };
    let (_, granted, closed) = trial(scenario, interrupt);
    println!("timing {elapsed} {granted} {closed}");
}

fn trial(scenario: Scenario, target: Stage) -> (u128, u128, u128) {
    let db = Database::temporary();
    let directory = tempfile::tempdir().expect("private file root");
    let trial = Trial::open(db.create(), directory.path(), scenario, target);
    gate("active");
    let started = Instant::now();
    trial.start();
    let measured = thread::scope(|scope| {
        if scenario.pump {
            let driver = &trial.probe.driver;
            let binding = trial.binding;
            scope.spawn(move || {
                loop {
                    match driver.pump(binding) {
                        Ok(progress) if progress.idle => break,
                        Ok(progress) => assert_eq!(progress.network_bytes, 0),
                        Err(DriverError::Closed) if target != Stage::Complete => break,
                        Err(error) => panic!("pump failed: {error:?}"),
                    }
                    assert!(started.elapsed() < TIMEOUT);
                }
            });
        }
        // No readback call may wake the owner before it processes the final
        // digest read. In a removal run the owner waits here for stop authority.
        trial.probe.wait();
        let elapsed = if target == Stage::Complete {
            trial.confirm();
            let nanos = started.elapsed().as_nanos();
            verify(&trial, scenario);
            nanos
        } else {
            assert_eq!(
                trial.task().selection(),
                Some(SelectionStatus::Pending(trial.next.key()))
            );
            0
        };
        let (grant, close) = stop(&trial);
        (elapsed, grant, close)
    });
    let task_id = trial.binding.attempt.execution.task;
    assert_eq!(
        trial.probe.driver.pump(trial.binding),
        Err(DriverError::Closed)
    );
    assert_eq!(trial.host.files(&trial.root).release(task_id), Ok(true));
    assert!(trial.task().is_released());
    trial.probe.driver.close().expect("driver joined");
    trial.root.close();
    trial.host.close();
    assert_eq!(db.totals().claims, 0);
    measured
}

fn verify(trial: &Trial, scenario: Scenario) {
    assert_eq!(
        trial.task().selection(),
        Some(SelectionStatus::Confirmed(trial.next.key()))
    );
    let retained = scenario.retained_bytes() / u64::from(scenario.width);
    // Include the extra never-submitted piece and all excluded pieces.
    for piece in 0..=scenario.pieces() {
        assert_eq!(
            trial.probe.driver.have(trial.binding, piece),
            Ok(u64::from(piece) < retained)
        );
    }
}

fn stop(trial: &Trial) -> (u128, u128) {
    let task = trial.task();
    let request = trial
        .client
        .remove(6, task.execution().task, task.control_version());
    let removed = Instant::now();
    trial.host.service.submit(request).expect("remove");
    let controls = trial.host.controls(&trial.probe);
    loop {
        match controls.drive(trial.binding).expect("stop and drain") {
            Progress::Uncertain | Progress::Paging | Progress::Stopping => {
                assert!(removed.elapsed() < TIMEOUT)
            }
            step => {
                assert_eq!(step, Progress::Drained);
                break;
            }
        }
    }
    trial.probe.elapsed(removed)
}
