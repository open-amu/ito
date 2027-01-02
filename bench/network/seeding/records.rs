//! Cold records use verified offline single-piece layouts. Only the active
//! record is restarted into a loopback session and receives an upload grant.

use super::{LENGTH, MIB, Trial, native, poll};
use ito_contracts::Database;
use ito_domain::{InstanceEpoch, ManifestId, SharingGoal, SharingPolicy};
use ito_libtorrent::{DriverError, Libtorrent, LoopbackSwarm};
use ito_ports::{acceptance::EngineService, control::Progress, sharing::SharingReply};
use ito_runtime::RecheckState;
use std::time::Instant;

fn permission(port: u16) -> LoopbackSwarm {
    LoopbackSwarm::plaintext(&[port], 128 * MIB, 128 * MIB).expect("source")
}

fn policy() -> SharingPolicy {
    SharingPolicy::Seed(SharingGoal::CONTINUOUS)
}

fn cold(trial: &mut Trial, count: u64) {
    let session = trial.host.session;
    for index in 1..count {
        let serial = 1000 + index;
        let (driver, binding) = native::open(&mut trial.host, trial.client, serial, &trial.root);
        let task_id = binding.attempt.execution.task;
        let before = trial.host.snapshot(trial.client.scope, task_id);
        trial
            .host
            .service
            .submit(
                trial
                    .client
                    .pause(serial + 200_000, task_id, before.control_version()),
            )
            .expect("park");
        poll("parked writer", || {
            let step = trial.host.controls(&driver).drive(binding).expect("pause");
            (step != Progress::Uncertain).then(|| assert_eq!(step, Progress::Applied))
        });
        let capture = trial
            .host
            .checkpoints(&driver)
            .configure_sharing(binding, policy())
            .expect("cold policy");
        assert_eq!(capture.verified(), [true]);
        driver.close().expect("release slot");
    }
    trial.host.session = session;
}

pub(super) fn start(database: &Database, count: u64, port: u16, magnet: String) -> Trial {
    let mut trial = Trial::with_swarm(database.create(), magnet.clone(), permission(port));
    let task = trial.select(MIB);
    let task_id = task.execution().task;
    trial.driver.start_transfer(&task).expect("download");
    poll("full payload", || {
        let observed = trial.driver.pump(trial.binding).expect("prepare");
        (observed.network_bytes == LENGTH && observed.idle && observed.checked).then_some(())
    });
    trial
        .host
        .service
        .submit(trial.client.pause(3, task_id, task.control_version()))
        .expect("pause");
    assert_eq!(trial.control(), Progress::Applied);
    let capture = trial
        .host
        .checkpoints(&trial.driver)
        .configure_sharing(trial.binding, policy())
        .expect("active policy");
    assert!(capture.verified().iter().all(|&bit| bit));
    cold(&mut trial, count);
    trial.driver.close().expect("retire prior session");
    trial.host.close();

    let start = Instant::now();
    let host = database.reopen();
    let client = host.client(1);
    let old = host.snapshot(client.scope, task_id);
    let mut session = old.execution().session;
    session.epoch = InstanceEpoch::new(session.epoch.get() + 1).expect("new session");
    let driver = Libtorrent::from_swarm(
        session,
        host.history,
        old.download(),
        ManifestId::new(71).expect("manifest"),
        magnet,
        permission(port),
        256,
    )
    .expect("new driver");
    let root = trial.root;
    let attempt = host
        .checkpoints(&driver)
        .restart(task_id, session, &root)
        .expect("handoff");
    let bound = host.snapshot(client.scope, task_id);
    let binding = bound.writers().bindings().next().expect("replacement");
    assert_eq!(binding.attempt, attempt);
    let restored = Trial {
        host,
        client,
        root,
        binding,
        driver,
    };
    let recheck_ns = recheck(&restored);

    let task = restored.task();
    restored
        .host
        .service
        .submit(client.resume(4, task_id, task.control_version()))
        .expect("resume");
    assert_eq!(restored.control(), Progress::Applied);
    restored
        .driver
        .start_transfer(&restored.task())
        .expect("resume transfer");
    let worker = restored.host.checkpoints(&restored.driver);
    assert_eq!(worker.sharing_policy(binding), Ok(policy()));
    let response = poll("sharing", || {
        let result = worker.drive_sharing(binding).expect("share");
        (result != SharingReply::Pending).then_some(result)
    });
    assert_eq!(response, SharingReply::Active);
    let actual: u64 = database
        .reader()
        .query_row("SELECT count(*) FROM sharing_settings", [], |row| {
            row.get(0)
        })
        .expect("independent count");
    assert_eq!(actual, count);
    println!(
        "ready {} {} {} {}",
        restored
            .driver
            .swarm(binding)
            .expect("listener")
            .listen_port,
        start.elapsed().as_nanos(),
        recheck_ns,
        LENGTH
    );
    restored
}

fn recheck(trial: &Trial) -> u128 {
    let binding = trial.binding;
    poll("metadata", || match trial.driver.pump(binding) {
        Err(DriverError::Pending) => None,
        observed => {
            let snapshot = observed.expect("discovery");
            assert_eq!(snapshot.network_bytes, 0);
            (snapshot.checked && snapshot.idle).then_some(())
        }
    });
    assert_eq!(trial.control(), Progress::Applied);
    assert_eq!(
        trial
            .host
            .controls(&trial.driver)
            .drive_selection(binding, &trial.root),
        Ok(Progress::Uncertain)
    );
    assert_eq!(trial.control(), Progress::Applied);
    let mut worker = trial.host.checkpoints(&trial.driver);
    poll("recheck", || {
        worker.recheck(binding, None).expect("hash").then_some(())
    });
    let report = worker.recheck_progress().expect("sealed");
    assert_eq!(report.phase, RecheckState::Complete);
    assert_eq!(report.checked_bytes, LENGTH);
    assert!(worker.completion(binding).expect("picker").all_verified());
    report.elapsed.as_nanos()
}
