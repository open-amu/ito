//! A duplicate is a readback, including across pause and resume. A
//! superseded or foreign grant cannot reopen an encrypted sender.

use super::{Format, Network, Peers};
use crate::transfer::{middle, wait_for_pieces};
use ito_domain::{SharingGoal, SharingPolicy};
use ito_ports::{
    sharing::{SharingDriver, SharingReply, SharingStatus, SharingStore},
    store::{History, StoreEpoch, StoreFailure},
};

#[test]
fn delayed_grants_never_reopen_a_paused_or_revoked_sender() {
    let (mut peers, magnet) = Peers::launch(Format::V1, Network::Swarm);
    let source = peers.source();
    let trial = source.trial(magnet);
    let task = trial.select(middle(&trial, Format::V1));
    let binding = trial.binding;
    let driver = &trial.driver;
    driver.start_transfer(&task).expect("allow download");
    wait_for_pieces(&trial, source.initial());
    let worker = trial.host.checkpoints(driver);
    let policy = SharingPolicy::DuringDownload(SharingGoal::CONTINUOUS);
    worker
        .configure_sharing(binding, policy.clone())
        .expect("policy");
    assert_eq!(worker.drive_sharing(binding), Ok(SharingReply::Active));
    let history = trial.host.history;
    let status = || {
        trial
            .host
            .store
            .sharing_status(history, &trial.task())
            .expect("status")
    };
    let grant = status().latest.expect("authorization");
    assert_eq!(driver.share(grant), Ok(SharingReply::Active));
    let foreign = SharingStatus::rebuild(
        policy,
        History {
            epoch: StoreEpoch::new(history.epoch.get() + 1).expect("new epoch"),
            ..history
        },
        &trial.task(),
        binding,
        grant.serial(),
        true,
        false,
    )
    .expect("foreign projection")
    .latest
    .expect("foreign grant");
    assert_eq!(driver.share(foreign), Err(StoreFailure::WrongEpoch));
    assert_eq!(
        driver.inspect_sharing(foreign),
        Err(StoreFailure::WrongEpoch)
    );

    assert_eq!(
        driver.inhibit_sharing(foreign.history(), binding),
        Err(StoreFailure::WrongEpoch)
    );
    assert_eq!(driver.inspect_sharing(grant), Ok(SharingReply::Active));
    driver
        .inhibit_sharing(history, binding)
        .expect("local fence");
    assert_eq!(driver.share(grant), Ok(SharingReply::Stopped));
    assert_eq!(worker.drive_sharing(binding), Ok(SharingReply::Active));
    let replacement = status().latest.expect("new serial after local fence");
    assert!(replacement.serial().get() > grant.serial().get());
    let grant = replacement;
    let id = task.execution().task;
    let paused = trial.motion(trial.client.pause(3, id, task.control_version()), true);
    assert_eq!(driver.share(grant), Ok(SharingReply::Stopped));
    trial.motion(trial.client.resume(4, id, paused.control_version()), false);
    assert_eq!(driver.share(grant), Ok(SharingReply::Stopped));
    assert!(!driver.swarm(binding).expect("observation").upload_enabled);
    assert_eq!(worker.drive_sharing(binding), Ok(SharingReply::Active));
    let newer = status().latest.expect("replacement grant");
    assert!(newer.serial().get() > grant.serial().get());
    assert_eq!(driver.share(grant), Err(StoreFailure::StalePlan));
    worker
        .configure_sharing(binding, SharingPolicy::Disabled)
        .expect("stop");
    assert_eq!(worker.drive_sharing(binding), Ok(SharingReply::Stopped));
    assert_eq!(driver.share(newer), Err(StoreFailure::StalePlan));
    assert_eq!(driver.inspect_sharing(newer), Err(StoreFailure::StalePlan));
    assert!(!driver.swarm(binding).expect("observation").upload_enabled);
    // Revocation must also refresh the native outbound scheduler. Resume
    // downloading from the original roster, with uploads still blocked.
    peers.remaining.publish_remaining();
    wait_for_pieces(&trial, Format::V1.selected_pieces());
    Format::V1.check_download(&trial.directory);
    assert!(!driver.swarm(binding).expect("completed").upload_enabled);
    trial.retire();
    peers.close();
}
