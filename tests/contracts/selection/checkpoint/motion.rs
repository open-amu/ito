//! A lost motion reply cannot authorize a capture or outlive its writer.
//! A sealed candidate still belongs to the same confirmed file group.

use super::*;
use ito_ports::{checkpoint::MeterBaseline, session::DriverSession};

#[test]
fn a_lost_resume_reply_after_the_first_seal_cannot_strand_the_next_session() {
    interrupted(false);
}

#[test]
fn a_lost_pause_reply_can_transfer_a_sealed_group_without_certifying_a_pause() {
    interrupted(true);
}

fn interrupted(pausing: bool) {
    let (mut trial, source) = restart::prepared();
    let picker = Picker::replacement(&trial, source.selection(), "test/1");
    let second = restart::handoff(&trial, &picker);
    let mut worker = trial.host.checkpoints(&picker);
    for _ in 0..8 {
        if worker.recheck(second, None).expect("recheck") {
            break;
        }
    }
    drop(worker);
    let task = trial.snapshot();
    assert!(!task.rechecking());
    let host = &trial.host;
    let latest = host
        .store
        .checkpoint(host.history, &task)
        .expect("load")
        .expect("sealed");
    let task_id = task.execution().task;
    let resumed = host
        .service
        .submit(trial.client.resume(4, task_id, task.control_version()))
        .expect("resume");
    if pausing {
        assert_eq!(
            host.controls(&trial.driver).drive(second),
            Ok(Progress::Applied)
        );
        host.service
            .submit(trial.client.pause(5, task_id, resumed.control_version))
            .expect("pause again");
    }
    let before = trial.snapshot();
    let proposal = Proposal::for_binding(&before, second).expect("motion");
    let action = host
        .store
        .begin_control(host.history, proposal)
        .expect("started");
    let session = Session {
        epoch: InstanceEpoch::new(picker.session().epoch.get() + 1).expect("next epoch"),
        ..picker.session()
    };
    let probe = Observer::for_session(&trial, session);
    assert_eq!(
        host.checkpoints(&probe)
            .restart(task_id, session, &trial.root),
        Err(WorkerError::Storage(StoreFailure::StalePlan))
    );
    let report = Report {
        action,
        outcome: Outcome::Unknown,
    };
    assert_eq!(
        host.store.finish_control(host.history, action, report),
        Ok(Progress::Uncertain)
    );
    let pending = trial.snapshot();
    assert_eq!(pending.writers().binding_paused(second), Some(!pausing));
    assert!(matches!(
        host.store.group(host.history, &pending),
        Err(StoreFailure::StalePlan)
    ));
    assert_eq!(
        host.store.checkpoint(host.history, &pending),
        Err(StoreFailure::StalePlan)
    );
    assert_eq!(
        host.checkpoints(&probe)
            .restart(task_id, session, &trial.root),
        Err(WorkerError::Storage(StoreFailure::Busy))
    );
    assert_eq!(probe.calls(), 0);
    assert_eq!(trial.snapshot(), pending);

    trial.host.close();
    trial.driver = Driver::with_writer(session, BindingId::new(11).expect("next writer"));
    trial.host = trial.db.reopen();
    let fresh = Picker::replacement(&trial, latest.selection(), "test/1");
    let third = restart::handoff(&trial, &fresh);
    let after = trial.snapshot();
    assert_eq!(after.desired(), before.desired());
    assert_eq!(after.execution().generation.get(), 3);
    let inherited = trial
        .host
        .store
        .candidates(trial.host.history, &after)
        .expect("original slot");
    assert_eq!(inherited.serial(), latest.serial());
    assert_eq!(inherited.binding(), latest.binding());
    assert_eq!(inherited.verified(), latest.verified());
    assert_eq!(inherited.selection(), latest.selection());
    assert_eq!(inherited.stats(), latest.stats());
    assert!(matches!(latest.baseline(), MeterBaseline::Drained(_)));
    assert!(matches!(inherited.baseline(), MeterBaseline::Open(_)));
    let late = Report {
        action,
        outcome: Outcome::Applied,
    };
    assert_eq!(
        trial.host.controls(&trial.driver).observe(late),
        Ok(Progress::Idle)
    );
    assert_eq!(trial.snapshot(), after);
    assert_eq!(after.writers().binding_paused(third), Some(true));
    let mut worker = trial.host.checkpoints(&fresh);
    for _ in 0..8 {
        if worker.recheck(third, None).expect("finish") {
            break;
        }
    }
    let next = trial
        .host
        .store
        .checkpoint(trial.host.history, &trial.snapshot())
        .expect("readback")
        .expect("replacement");
    assert_eq!(next.stats().ratio(), None);
    assert!(next.stats().gaps().download && next.stats().gaps().upload);
    assert!(matches!(next.baseline(), MeterBaseline::Drained(_)));
}
