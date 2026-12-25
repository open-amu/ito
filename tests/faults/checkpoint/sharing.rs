//! A host setting survives a restart. Its earlier authorization never
//! follows the task to the next session, even after a clean handoff.

use super::super::{
    Trial,
    layout::PIECE,
    seed::FIRST_AVAILABLE,
    swarm::{reject_damaged_neighbor, reject_interior, share_interior},
};
use ito_contracts::Host;
use ito_domain::{SharingCondition, SharingGoal, SharingPolicy, Task};
use ito_ports::{
    checkpoint::Checkpoint,
    sharing::{SharingAction, SharingDriver, SharingReply, SharingStore},
    store::StoreFailure,
};

fn policy() -> SharingPolicy {
    SharingPolicy::Always(
        SharingGoal::any(&[SharingCondition::Ratio {
            uploaded: 1,
            downloaded: 1,
        }])
        .expect("unit ratio"),
    )
}

pub(super) fn activate(trial: &Trial<()>) {
    let worker = trial.host.checkpoints(&trial.driver);
    assert_eq!(
        worker.sharing_policy(trial.binding),
        Ok(SharingPolicy::Disabled)
    );
    worker
        .configure_sharing(trial.binding, policy())
        .expect("configure");
    assert_eq!(
        worker.drive_sharing(trial.binding),
        Ok(SharingReply::Active)
    );
    share_interior(trial);
    assert_eq!(worker.sharing_policy(trial.binding), Ok(policy()));
}

// The first receiver was served before the last periodic checkpoint.
// Keep its durable authorization outstanding while a fresh receiver
// forces a real disk read of the changed neighboring piece.
pub(super) fn fault(trial: &Trial<()>, grant: SharingAction) {
    let driver = &trial.driver;
    let binding = trial.binding;
    assert_eq!(driver.inspect_sharing(grant), Ok(SharingReply::Active));
    assert_eq!(driver.have(binding, FIRST_AVAILABLE + 1), Ok(true));
    let before = driver.disk_stats(binding).expect("before damaged request");
    reject_damaged_neighbor(trial);
    let after = driver.disk_stats(binding).expect("after damaged request");
    assert_eq!(after.upload_misses - before.upload_misses, 1);
    assert_eq!(after.upload_bytes - before.upload_bytes, PIECE as u64);
    assert_eq!(after.upload_hits, before.upload_hits);
    assert_eq!(driver.inspect_sharing(grant), Ok(SharingReply::Stopped));
    let status = driver.swarm(binding).expect("stopped sender");
    assert!(status.upload_fault && !status.upload_enabled);
    assert_eq!(status.upload_pending, 0);
    assert_eq!(status.uploaded_bytes, PIECE as u64);
    assert!(driver.pump(binding).expect("read failure").needs_recheck);
    assert_eq!(driver.have(binding, FIRST_AVAILABLE), Ok(true));
    assert_eq!(driver.have(binding, FIRST_AVAILABLE + 1), Ok(false));
    assert_eq!(prior(&trial.host, &trial.task()), Some(grant));
}

pub(super) fn prior(host: &Host, task: &Task) -> Option<SharingAction> {
    if task.rechecking() || task.confirmed_selection().is_none() {
        return None;
    }
    let status = host
        .store
        .sharing_status(host.history, task)
        .expect("previous setting");
    if status.policy == SharingPolicy::Disabled {
        assert_eq!(status.latest, None);
        return None;
    }
    assert_eq!(status.policy, policy());
    let grant = status.latest.expect("authorized sender");
    assert!(grant.enabled());
    Some(grant)
}

pub(super) fn reject_prior(trial: &Trial<()>, grant: SharingAction) {
    assert_ne!(trial.binding, grant.binding());
    let driver = &trial.driver;
    assert_eq!(
        driver.inspect_sharing(grant),
        Err(StoreFailure::Unauthorized)
    );
    assert_eq!(driver.share(grant), Err(StoreFailure::Unauthorized));
}

pub(super) fn restored(trial: &Trial<()>, checkpoint: &Checkpoint) {
    let status = trial
        .host
        .store
        .sharing_status(trial.host.history, &trial.task())
        .expect("inherited intent");
    assert_eq!(status.latest, None);
    if checkpoint.stats().uploaded_bytes() == 0 {
        assert_eq!(status.policy, SharingPolicy::Disabled);
        return;
    }
    assert_eq!(checkpoint.stats().uploaded_bytes(), PIECE as u64);
    assert!(checkpoint.stats().active_ms() > 0);
    assert_eq!(checkpoint.stats().active_counter_ms(), 0);
    assert_eq!(checkpoint.stats().last_sample().uploaded_bytes, 0);
    assert_eq!(status.policy, policy());
    let writer = trial.driver.swarm(trial.binding).expect("fresh writer");
    assert!(!writer.upload_enabled && !writer.upload_fault);
    assert_eq!(writer.upload_pending, 0);
    assert_eq!(writer.uploaded_bytes, 0);
}

// Both writers saw valid files. The old serial still cannot authorize a
// new grant when an interrupted transfer leaves either byte counter open.
pub(super) fn check_ratio(trial: &Trial<()>, drained: bool) -> bool {
    let worker = trial.host.checkpoints(&trial.driver);
    let setting = worker.sharing_policy(trial.binding).expect("policy");
    if setting == SharingPolicy::Disabled {
        return false;
    }
    assert_eq!(setting, policy());
    let expected = if drained {
        SharingReply::Active
    } else {
        SharingReply::Stopped
    };
    assert_eq!(worker.drive_sharing(trial.binding), Ok(expected));
    assert_eq!(
        trial
            .driver
            .swarm(trial.binding)
            .expect("upload gate")
            .upload_enabled,
        drained
    );
    let status = trial
        .host
        .store
        .sharing_status(trial.host.history, &trial.task())
        .expect("new setting");
    let action = status.latest.expect("independent authorization");
    assert_eq!(action.binding(), trial.binding);
    assert_eq!(action.enabled(), drained);
    if !drained {
        // The replacement now holds good bytes. Even a valid incoming
        // request must fail while the sharing ratio is still uncertain.
        let stats = || {
            trial
                .driver
                .disk_stats(trial.binding)
                .expect("read counters")
        };
        let before = stats();
        reject_interior(trial);
        assert_eq!(stats().upload_bytes, before.upload_bytes);
        assert_eq!(
            trial
                .driver
                .swarm(trial.binding)
                .expect("denied")
                .uploaded_bytes,
            0
        );
    }
    true
}
