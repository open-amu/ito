//! A host setting survives a restart. Its earlier authorization never
//! follows the task to the next session, even after a clean handoff.

use super::super::{Trial, layout::PIECE, swarm::share_interior};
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
    assert!(
        !trial
            .driver
            .swarm(trial.binding)
            .expect("fresh writer")
            .upload_enabled
    );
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
    true
}
