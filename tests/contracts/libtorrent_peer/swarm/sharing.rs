//! Snapshot possession, policy, payload counters and transfer ownership must
//! agree. A disabled upload switch does not consume the file claim.

use super::{
    Availability, Format, LIMIT, Network, PIECE, Peers, Seed, Source, Tracker, Trial, poll,
    receiver::{Request, request},
};
use crate::{
    layout,
    transfer::{middle, wait_for_pieces},
};
use ito_domain::{
    Completion, FileId, Selection, SharingCondition, SharingDecision, SharingGoal, SharingPolicy,
};
use ito_ports::sharing::SharingReply;
use std::time::Instant;

pub(super) fn apply(trial: &Trial, policy: SharingPolicy, expected: SharingReply) {
    let host = trial.host.checkpoints(&trial.driver);
    host.configure_sharing(trial.binding, policy)
        .expect("seal upload intent");
    let latest = poll("physical sharing state", || {
        let reply = host.drive_sharing(trial.binding).expect("resolve sharing");
        (reply != SharingReply::Pending).then_some(reply)
    });
    assert_eq!(latest, expected);
    let status = trial.driver.swarm(trial.binding).expect("swarm");
    assert_eq!(status.upload_enabled, expected == SharingReply::Active);
    assert!(!status.upload_fault);
}

#[test]
fn an_incomplete_picker_may_share_only_after_the_explicit_download_grant() {
    let (mut peers, magnet) = Peers::launch(Format::V1, Network::Swarm);
    let source = peers.source();
    let trial = source.trial(magnet);
    let choice = middle(&trial, Format::V1);
    let task = trial.select(choice);
    reject_duplicate(&trial);
    peers.assert_fenced();
    trial.driver.start_transfer(&task).expect("download grant");
    wait_for_pieces(&trial, source.initial());
    assert_eq!(
        trial
            .host
            .checkpoints(&trial.driver)
            .completion(trial.binding),
        Ok(Completion::Incomplete)
    );
    apply(
        &trial,
        SharingPolicy::Seed(SharingGoal::CONTINUOUS),
        SharingReply::Stopped,
    );
    request(&trial, Request::Blocked, 0);
    apply(
        &trial,
        SharingPolicy::DuringDownload(SharingGoal::CONTINUOUS),
        SharingReply::Active,
    );
    request(&trial, Request::Interior, PIECE as u64);
    apply(&trial, SharingPolicy::Disabled, SharingReply::Stopped);
    request(&trial, Request::Blocked, 0);
    trial.retire();
    peers.close();
}

#[test]
fn a_complete_seeder_requires_encryption_and_a_fresh_sharing_grant_after_pause() {
    let (mut seed, port, magnet) = Seed::launch(Format::V1, Availability::SecureFull);
    let tracker = Tracker::launch(&magnet, &[port]);
    let source = Source::Tracked {
        tracker: tracker.port,
        primary: port,
        other: None,
    };
    let trial = source.trial(magnet);
    let middle = middle(&trial, Format::V1);
    let files = [1, 2, 3].map(|slot| FileId::new(slot).expect("v1 slot"));
    let full = Selection::new(middle.manifest(), middle.manifest_id(), &files).expect("all");
    let grant = trial.select(full.clone());
    assert_eq!(seed.uploaded(), 0);
    let started = Instant::now();
    trial.driver.start_transfer(&grant).expect("allow transfer");
    let observed = wait_for_pieces(&trial, 0..34);
    let total = layout::check_complete_files(&trial.directory);
    assert_eq!(observed.network_bytes, total);
    assert_eq!(seed.uploaded(), total);
    assert!(total <= u64::from(LIMIT) * (started.elapsed().as_secs() + 2));
    seed.close();
    tracker.close();

    let worker = trial.host.checkpoints(&trial.driver);
    assert!(
        worker
            .completion(trial.binding)
            .expect("inventory")
            .all_verified()
    );
    request(&trial, Request::Blocked, 0);
    let goal = SharingGoal::any(&[SharingCondition::UploadedBytes(total)]).expect("upload quota");
    apply(
        &trial,
        SharingPolicy::Seed(goal.clone()),
        SharingReply::Active,
    );
    request(&trial, Request::Plaintext, 0);
    request(&trial, Request::Complete, total);
    let assessment = worker.sharing(trial.binding, &goal).expect("counters");
    assert_eq!(assessment.decision(), SharingDecision::Stop);
    assert_eq!(assessment.stats().downloaded_bytes(), total);
    assert_eq!(assessment.stats().uploaded_bytes(), total);
    assert!(assessment.stats().active_ms() > 0);
    assert_eq!(
        worker.drive_sharing(trial.binding),
        Ok(SharingReply::Stopped)
    );
    assert!(
        !trial
            .driver
            .swarm(trial.binding)
            .expect("stopped")
            .upload_enabled
    );
    assert!(!trial.task().is_released());
    assert_eq!(layout::check_complete_files(&trial.directory), total);

    apply(
        &trial,
        SharingPolicy::Seed(SharingGoal::CONTINUOUS),
        SharingReply::Active,
    );
    let task_id = grant.execution().task;
    let paused = trial.motion(
        trial
            .client
            .pause(3, task_id, trial.task().control_version()),
        true,
    );
    assert!(
        !trial
            .driver
            .swarm(trial.binding)
            .expect("paused")
            .upload_enabled
    );
    trial.motion(
        trial.client.resume(4, task_id, paused.control_version()),
        false,
    );
    assert!(
        !trial
            .driver
            .swarm(trial.binding)
            .expect("resumed")
            .upload_enabled
    );
    apply(&trial, SharingPolicy::Disabled, SharingReply::Stopped);
    request(&trial, Request::Blocked, 0);
    trial.retire();
}

#[test]
fn a_boundary_piece_with_an_unselected_prefix_stays_private_even_when_uploads_are_enabled() {
    let (seed, port, magnet) = Seed::launch(Format::V1, Availability::SecureFull);
    let tracker = Tracker::launch(&magnet, &[port]);
    let source = Source::Tracked {
        tracker: tracker.port,
        primary: port,
        other: None,
    };
    let trial = source.trial(magnet);
    let choice = middle(&trial, Format::V1);
    let task = trial.select(choice);
    trial.driver.start_transfer(&task).expect("download");
    wait_for_pieces(&trial, Format::V1.selected_pieces());
    seed.close();
    tracker.close();
    Format::V1.check_download(&trial.directory);
    apply(
        &trial,
        SharingPolicy::Always(SharingGoal::CONTINUOUS),
        SharingReply::Active,
    );
    request(&trial, Request::Boundary, 0);
    request(&trial, Request::Interior, PIECE as u64);
    trial.retire();
}

fn reject_duplicate(trial: &Trial) {
    use ito_domain::Creation;
    use ito_ports::acceptance::EngineService;

    let original = trial.task();
    let files = trial.host.files(&trial.root);
    let source = original.download().source.get();
    let other = files
        .create(trial.client.create(70, source, 71), &crate::targets())
        .expect("same source, separate output");
    let attempt = trial
        .host
        .delivery(&trial.driver)
        .dispatch_files(other.task, &trial.root)
        .expect("delivery rejected, binding retained");
    let rejected = trial.host.snapshot(trial.client.scope, other.task);
    assert!(
        matches!(rejected.creation(), Creation::Rejected(number, _) if number == attempt.number)
    );
    assert_eq!(rejected.writers().bindings().count(), 0);
    assert_eq!(trial.task(), original);
    trial
        .host
        .service
        .submit(
            trial
                .client
                .remove(72, other.task, rejected.control_version()),
        )
        .expect("remove rejected duplicate");
    assert_eq!(files.release(other.task), Ok(true));
}
