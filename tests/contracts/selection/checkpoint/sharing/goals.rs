//! A task can continue downloading after its first ratio stop. A larger
//! denominator and a lost physical reply must not issue another enable.

#[path = "goals/proof.rs"]
mod proof;

use super::*;
use ito_ports::{acceptance::ConfigureTask, sharing::SharingIntent};

fn configure(t: &Trial, number: u64, policy: &SharingPolicy) {
    let task = t.snapshot();
    let mut request = t.request(number);
    request.command = Command::ConfigureTask(ConfigureTask {
        task: task.execution().task,
        expected: task.control_version(),
        request: request.command.id(),
        setting: ito_ports::acceptance::TaskSetting::Sharing(SharingIntent::new(policy)),
    });
    let receipt = t.host.service.submit(request.clone()).expect("configure");
    assert_eq!(t.host.service.submit(request), Ok(receipt));
}

#[test]
fn more_downloads_cannot_reopen_a_met_ratio_after_an_uncertain_stop_and_reopen() {
    let mut t = installed();
    let goal = SharingGoal::any(&[SharingCondition::Ratio {
        uploaded: 1,
        downloaded: 1,
    }])
    .expect("equal");
    let policy = DuringDownload(goal);
    configure(&t, 3, &policy);
    let clock = Clock::default();
    let binding = t.binding;
    let before = t.snapshot();
    {
        let d = Observer::new(&t);
        d.sharing.verified.set(Some([false, true, false]));
        let h = &t.host;
        let worker = Checkpoints::new(h.store.as_ref(), h.history, &d, &h.scheduler, &clock);
        assert_eq!(worker.drive_sharing(binding), Ok(Active));
        d.sharing.uploaded.set(5);
        d.sharing.reply.set(Some(Err(StoreFailure::OutcomeUnknown)));
        clock.set(5);
        assert_eq!(
            worker.drive_sharing(binding),
            Err(WorkerError::Storage(StoreFailure::OutcomeUnknown))
        );
        assert_eq!(d.sharing.sends.borrow().len(), 2);
        assert!(!d.sharing.gate.get());
        assert!(!latest(&t).expect("stop").enabled());
    }
    let stopped = t.snapshot();
    for _ in 0..2 {
        t.host.close();
        t.host = t.db.reopen();
        let d = Observer::new(&t);
        d.sharing.verified.set(Some([false, true, false]));
        d.sharing.uploaded.set(5);
        d.downloaded.set(20);
        clock.set(40);
        let h = &t.host;
        let key = |task: &Task| {
            (
                task.execution().task,
                task.control_version(),
                task.revision(),
            )
        };
        let details = h
            .store
            .task_details(t.client.scope, &[key(&before), key(&stopped)])
            .expect("ordered revisions");
        assert_eq!(details[0].intent, details[1].intent);
        assert_eq!(details[0].reached, None);
        assert!(!details[0].has_meter);
        assert_eq!(
            details[1].reached,
            Some(ito_domain::SharingEnd::Reached(SharingCondition::Ratio {
                uploaded: 1,
                downloaded: 1
            }))
        );
        assert!(details[1].has_meter);
        let worker = Checkpoints::new(h.store.as_ref(), h.history, &d, &h.scheduler, &clock);
        assert_eq!(worker.sharing_policy(binding), Ok(policy.clone()));
        assert_eq!(worker.drive_sharing(binding), Ok(Stopped));
        assert!(!d.sharing.gate.get());
        assert!(d.sharing.sends.borrow().is_empty());
        assert_eq!(d.sharing.inspections.get(), 1);
        assert_eq!(t.snapshot(), stopped);
        assert_eq!(events(&t), ["sharing_enable", "sharing_disable"]);
    }
    configure(&t, 4, &DuringDownload(SharingGoal::CONTINUOUS));
    let d = Observer::new(&t);
    d.sharing.verified.set(Some([false, true, false]));
    d.sharing.uploaded.set(5);
    d.downloaded.set(20);
    let h = &t.host;
    let worker = Checkpoints::new(h.store.as_ref(), h.history, &d, &h.scheduler, &clock);
    assert_eq!(worker.drive_sharing(binding), Ok(Active));
    assert_eq!(d.sharing.sends.borrow().len(), 1);
}

#[test]
fn a_periodic_seal_preserves_the_first_met_threshold_before_the_next_network_turn() {
    let t = installed();
    let ratio = SharingCondition::Ratio {
        uploaded: 1,
        downloaded: 1,
    };
    configure(
        &t,
        3,
        &DuringDownload(SharingGoal::any(&[ratio]).expect("ratio")),
    );
    let d = Observer::new(&t);
    d.sharing.verified.set(Some([false, true, false]));
    let worker = t.host.checkpoints(&d);
    let b = t.binding;
    assert_eq!(worker.drive_sharing(b), Ok(Active));
    d.sharing.uploaded.set(5);
    assert!(matches!(
        worker.periodic(b),
        Ok(ito_runtime::Periodic::Captured(_))
    ));
    d.downloaded.set(20);
    assert_eq!(worker.drive_sharing(b), Ok(Stopped));
    assert!(!d.sharing.gate.get());
    assert_eq!(events(&t), ["sharing_enable", "sharing_disable"]);
    assert_eq!(
        t.host
            .store
            .sharing_status(t.host.history, &t.snapshot())
            .expect("reason")
            .reached,
        Some(ito_domain::SharingEnd::Reached(ratio))
    );
}
