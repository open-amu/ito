//! A replacement starts without possession or a read grant, even if the
//! prior picker had already verified every candidate before the crash.

#[path = "restart/step.rs"]
mod step;

use super::{
    super::{DriverError, Trial, transfer::middle},
    FIRST_AVAILABLE, Launch, Role, finish, inherited, poll,
    process::{Cut, barrier},
    session::{reject_live_handoff, start},
};
use ito_domain::{Binding, Completion, Desired, Selection};
use ito_ports::{
    checkpoint::{CheckpointDriver, CheckpointStore},
    control::{Action, Progress},
};
use ito_runtime::{RecheckState, WorkerError};
use std::time::Instant;

fn install(
    trial: &Trial<()>,
    launch: &Launch<'_>,
    cut: Option<Cut>,
    previous: Option<Action>,
) -> (Selection, Binding) {
    let bound = trial.task();
    if matches!(cut, Some(Cut::Bound)) {
        inherited::interrupt(trial, Cut::Bound);
    }
    let choice = middle(trial, launch.format);
    if matches!(cut, Some(Cut::Paused)) {
        // No proof wait. This writer may lose its only metadata peer.
        assert_eq!(trial.drive(), Progress::Applied);
        inherited::interrupt(trial, Cut::Paused);
    }
    launch.source.check_encryption(trial);
    // A v2-only magnet must collect the piece proof before a pause
    // disconnects its sole metadata peer. Payload is still forbidden.
    poll("restart proof", || {
        let observed = trial.driver.pump(trial.binding).expect("collect proofs");
        assert_eq!(observed.network_bytes, 0);
        assert!(!observed.transferring);
        launch
            .source
            .initial()
            .all(|index| {
                trial
                    .driver
                    .restart_ready(trial.binding, index)
                    .expect("restart proof")
            })
            .then_some(())
    });
    assert_eq!(trial.drive(), Progress::Applied);
    assert_eq!(
        trial.task().writers().binding_paused(trial.binding),
        Some(true)
    );
    let controls = trial.host.controls(&trial.driver);
    assert_eq!(
        controls.drive_selection(trial.binding, &trial.root),
        Ok(Progress::Uncertain)
    );
    if let Some(action) = previous {
        inherited::late_reply(trial, &choice, action);
    }
    if matches!(cut, Some(Cut::Selecting)) {
        inherited::interrupt(trial, Cut::Selecting);
    }
    assert_eq!(trial.drive(), Progress::Applied);
    let paused = trial.task();
    assert_eq!(paused.desired(), bound.desired());
    assert_eq!(paused.control_version(), bound.control_version());
    assert_eq!(paused.confirmed_selection(), Some(choice.key()));
    assert_eq!(paused.writers().binding_paused(trial.binding), Some(true));
    assert_eq!(trial.driver.have(trial.binding, FIRST_AVAILABLE), Ok(false));
    assert_eq!(
        trial.driver.start_transfer(&paused),
        Err(DriverError::Unauthorized)
    );
    let source = trial
        .host
        .store
        .candidates(trial.host.history, &paused)
        .expect("sealed origin");
    let shared = source.stats().uploaded_bytes() > 0;
    let previous = if trial.host.store.previously_clean() {
        2
    } else {
        1
    };
    assert_eq!(source.serial().get(), previous + 2 * u64::from(shared));
    assert_eq!(source.binding().attempt.execution.generation.get(), 1);
    assert_eq!(source.selection(), &choice);
    assert!(
        launch
            .source
            .initial()
            .all(|index| source.verified()[index as usize])
    );
    assert_eq!(source.stats().downloaded_bytes(), launch.source.bytes());
    assert_eq!(
        trial
            .driver
            .restart_cursor(trial.host.history, trial.binding, &choice),
        Ok(0.into())
    );
    (choice, source.binding())
}

pub(super) fn restart(launch: Launch<'_>, cut: Option<Cut>) {
    let opened = Instant::now();
    let (trial, previous) = start(&launch, cut.map_or(Role::Restart, Role::Interrupt));
    let (choice, original) = install(&trial, &launch, cut, previous);
    let paused = trial.task();
    let mut worker = trial.host.checkpoints(&trial.driver);
    assert_eq!(
        worker.capture(trial.binding),
        Err(WorkerError::CheckpointRecheckRequired(trial.binding))
    );
    if let Some(cut) = cut {
        // A normal page can submit and settle several pieces. Yield at
        // each transition so the supervisor can target the exact cut.
        let driver = step::Step(&trial.driver);
        let mut worker = trial.host.checkpoints(&driver);
        let cursor = || {
            trial
                .driver
                .restart_cursor(trial.host.history, trial.binding, &choice)
                .expect("cursor")
                .start
        };
        assert_eq!(worker.recheck(trial.binding, None), Ok(false));
        assert_eq!(cursor(), FIRST_AVAILABLE);
        if matches!(cut, Cut::Verified) {
            poll("settled candidate", || {
                assert_eq!(worker.recheck(trial.binding, None), Ok(false));
                (cursor() == FIRST_AVAILABLE + 1).then_some(())
            });
            assert_eq!(trial.driver.have(trial.binding, FIRST_AVAILABLE), Ok(true));
        }
        assert_eq!(trial.task(), paused);
        assert_eq!(
            trial.host.store.checkpoint(trial.host.history, &paused),
            Ok(None)
        );
        assert_eq!(
            trial
                .host
                .scheduler
                .usage()
                .expect("pending worker")
                .messages,
            1
        );
        reject_live_handoff(&trial, &launch);
        assert_eq!(
            trial.driver.start_transfer(&trial.task()),
            Err(DriverError::Unauthorized)
        );
        barrier("rechecking");
        panic!("interrupted worker was not killed");
    }
    poll("checkpoint candidates", || {
        worker
            .recheck(trial.binding, None)
            .expect("recheck")
            .then_some(())
    });
    // Host timing includes opening the profile, taking the locks, metadata
    // discovery and confirmation. Only the worker counts settled piece bytes.
    let report = worker.recheck_progress().expect("sealed recheck");
    let elapsed = opened.elapsed();
    assert_eq!(report.binding, trial.binding);
    assert_eq!(report.phase, RecheckState::Complete);
    assert_eq!(report.checked_bytes, launch.source.bytes());
    assert!(elapsed >= report.elapsed);
    println!(
        "\nRECHECK restart_us={} recheck_us={} checked_bytes={}",
        elapsed.as_micros(),
        report.elapsed.as_micros(),
        report.checked_bytes
    );
    let mut initial = launch.source.initial();
    let last = initial.next_back().expect("received a piece");
    assert!(initial.all(|index| {
        trial
            .driver
            .have(trial.binding, index)
            .expect("earlier piece")
    }));
    let recovered = trial
        .driver
        .have(trial.binding, last)
        .expect("fresh picker");
    let observed = trial.driver.pump(trial.binding).expect("rechecked");
    assert!(observed.paused && !observed.transferring && observed.idle && observed.checked);
    assert_eq!(observed.network_bytes, 0);
    assert_eq!(worker.completion(trial.binding), Ok(Completion::Incomplete));
    let rebuilt = trial.task();
    assert!(!rebuilt.rechecking());
    assert_eq!(rebuilt.desired(), paused.desired());
    assert_eq!(rebuilt.control_version(), paused.control_version());
    assert_eq!(rebuilt.revision().get(), paused.revision().get() + 1);
    let sealed = trial
        .host
        .store
        .checkpoint(trial.host.history, &rebuilt)
        .expect("readback")
        .expect("rechecked capture");
    match rebuilt.desired() {
        Desired::Paused => assert_eq!(worker.capture(trial.binding), Ok(sealed.clone())),
        Desired::Run => assert!(matches!(
            worker.capture(trial.binding),
            Err(WorkerError::Planning(_))
        )),
        Desired::Removed => panic!("unexpected removal"),
    }
    assert_eq!(trial.task(), rebuilt);
    assert_eq!(sealed.serial().get(), 1);
    super::sharing::restored(&trial, &sealed);
    assert_eq!(sealed.stats().last_sample().binding, trial.binding);
    assert_eq!(sealed.stats().last_sample().downloaded_bytes, 0);
    assert_eq!(sealed.stats().downloaded_bytes(), launch.source.bytes());
    assert_eq!(sealed.stats().is_complete(), launch.drained);
    assert_eq!(
        sealed.stats().ratio(),
        launch
            .drained
            .then_some((sealed.stats().uploaded_bytes(), launch.source.bytes(),))
    );
    assert_eq!(sealed.verified()[last as usize], recovered);
    assert_eq!(
        sealed.verified().iter().filter(|bit| **bit).count(),
        launch.source.initial().len() - usize::from(!recovered)
    );
    assert_eq!(
        trial.driver.start_transfer(&paused),
        Err(DriverError::Unauthorized)
    );
    barrier(if recovered { "verified" } else { "missing" });
    drop(worker);
    finish::complete(trial, &launch, &choice, recovered, original);
}
