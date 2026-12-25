//! The original picker publishes one flushed snapshot. A clean exit must
//! also publish the last progress after an earlier timer sample.

use super::{
    super::{
        Trial,
        transfer::{middle, partial, wait_for_pieces},
    },
    Launch, Role, Source, layout,
    process::{Origin, barrier},
    session::{reject_live_handoff, start},
};
use ito_domain::{Completion, Desired};
use ito_ports::checkpoint::CheckpointStore;
use ito_runtime::{Periodic, scheduler::Capacity, shutdown::ShutdownState};
use std::time::Duration;

pub(super) fn capture(launch: Launch<'_>, origin: Origin) {
    let (trial, action) = start(&launch, Role::Capture(origin));
    assert_eq!(action, None);
    let choice = middle(&trial, launch.format);
    launch.source.check_encryption(&trial);
    layout::check_empty(&trial.directory, 0);
    trial.select(choice.clone());
    if let Source::Tracked { .. } = launch.source {
        let before = trial.driver.pump(trial.binding).expect("selection fence");
        assert_eq!(before.network_bytes, 0);
        assert!(!before.transferring);
        layout::check_empty(&trial.directory, 1);
        barrier("selected");
    }
    if matches!(origin, Origin::Shutdown | Origin::SharingShutdown) {
        let worker = trial.host.checkpoints(&trial.driver);
        let Periodic::Captured(empty) = worker.periodic(trial.binding).expect("before transfer")
        else {
            panic!("first capture deferred")
        };
        assert!(empty.verified().iter().all(|bit| !bit));
        assert_eq!(empty.serial().get(), 1);
        assert_eq!(empty.stats().downloaded_bytes(), 0);
    }
    let selected = trial.task();
    trial
        .driver
        .start_transfer(&selected)
        .expect("first transfer");
    let first = wait_for_pieces(&trial, launch.source.initial());
    assert_eq!(first.network_bytes, launch.source.bytes());
    if let Source::Tracked { .. } = launch.source {
        partial(&trial, &selected, &first.manifest, launch.format);
    }
    let worker = trial.host.checkpoints(&trial.driver);
    assert_eq!(worker.completion(trial.binding), Ok(Completion::Incomplete));
    let shared = matches!(origin, Origin::Sharing | Origin::SharingShutdown);
    if shared {
        super::sharing::activate(&trial);
    }
    let saved = match origin {
        Origin::Pause => {
            trial.motion(
                trial
                    .client
                    .pause(3, launch.task, selected.control_version()),
                true,
            );
            let snapshot = worker.capture(trial.binding).expect("durable checkpoint");
            let sealed = trial.task();
            assert_eq!(sealed.desired(), Desired::Paused);
            assert_eq!(worker.capture(trial.binding), Ok(snapshot.clone()));
            assert_eq!(trial.task(), sealed);
            snapshot
        }
        Origin::Shutdown | Origin::SharingShutdown => {
            drop(worker);
            return shutdown(trial, &choice);
        }
        Origin::Periodic | Origin::Sharing => {
            let before = trial.task();
            let Periodic::Captured(snapshot) =
                worker.periodic(trial.binding).expect("initial tick")
            else {
                panic!("first capture deferred")
            };
            let sealed = trial.task();
            assert_eq!(sealed.control_version(), selected.control_version());
            assert_eq!(sealed.revision().get(), before.revision().get() + 1);
            assert_eq!(sealed.desired(), Desired::Run);
            assert_eq!(sealed.writers().binding_paused(trial.binding), Some(false));
            let after = trial.driver.pump(trial.binding).expect("still running");
            assert!(after.transferring && !after.paused);
            let replacement = trial.host.checkpoints(&trial.driver);
            assert!(matches!(
                replacement.periodic(trial.binding),
                Ok(Periodic::Deferred(delay)) if !delay.is_zero() && delay <= Duration::from_secs(30)
            ));
            assert_eq!(trial.task(), sealed);
            snapshot
        }
    };
    let mut expected = vec![false; first.manifest.piece_count() as usize];
    for index in launch.source.initial() {
        expected[index as usize] = true;
    }
    assert_eq!(saved.verified(), expected);
    assert_eq!(saved.stats().downloaded_bytes(), first.network_bytes);
    assert!(saved.stats().is_complete());
    assert_eq!(saved.binding(), trial.binding);
    assert_eq!(saved.serial().get(), if shared { 3 } else { 1 });
    assert_eq!(
        saved.stats().uploaded_bytes(),
        u64::from(shared) * layout::PIECE as u64
    );
    assert_eq!(
        trial
            .host
            .store
            .checkpoint(trial.host.history, &trial.task()),
        Ok(Some(saved))
    );
    reject_live_handoff(&trial, &launch);
    let mut host = trial
        .driver
        .transfer_waiter(trial.binding)
        .expect("live sender");
    assert_eq!(host.wait(Duration::ZERO), Ok(false));
    trial
        .driver
        .pump(trial.binding)
        .expect("pre-kill inspection");
    trial
        .driver
        .post_stats(trial.binding)
        .expect("leave a pending hint");
    assert!(matches!(
        trial.driver.transfer_waiter(trial.binding),
        Err(ito_libtorrent::DriverError::Pending)
    ));
    if !launch.drained {
        super::playback::interrupt(&trial, &choice);
    }
    barrier("saved");
    drop(host);
    panic!("issuing host was not killed");
}

fn shutdown(trial: Trial<()>, choice: &ito_domain::Selection) {
    let host = &trial.host;
    let running = trial.task();
    let task_id = running.execution().task;
    let files = host.files(&trial.root);
    let mut playback = files
        .playback(trial.client.scope, task_id, choice.key(), &trial.driver)
        .expect("playback session");
    playback.open(choice.files()[0]).expect("reader");
    playback.close().expect("release before shutdown");
    assert_eq!(host.scheduler.usage(), Ok(Capacity::default()));
    assert_eq!(host.scheduler.playback_bytes(), Ok(0));
    assert!(matches!(
        host.checkpoints(&trial.driver).periodic(trial.binding),
        Ok(Periodic::Deferred(delay)) if !delay.is_zero() && delay <= Duration::from_secs(30)
    ));
    assert_eq!(trial.task(), running);
    let writers = [trial.binding];
    let mut close = host
        .managed_shutdown(&trial.driver, &trial.root, &writers)
        .expect("owned sessions");
    super::poll("clean shutdown", || {
        match close.close(Duration::from_secs(1)).expect("shutdown") {
            ShutdownState::Clean => Some(()),
            ShutdownState::Pending | ShutdownState::TimedOut => None,
        }
    });
    assert_eq!(close.close(Duration::ZERO), Ok(ShutdownState::Clean));
    drop(close);
    assert_eq!(host.scheduler.usage(), Ok(Capacity::default()));
    assert_eq!(
        trial.driver.start_transfer(&running),
        Err(super::super::DriverError::Closed)
    );
    barrier("closed");
    trial.driver.close().expect("join driver");
    trial.root.close();
    trial.host.close();
}
