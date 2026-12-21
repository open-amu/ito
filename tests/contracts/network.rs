//! Exercise host policy through the public runtime and an independent SQL reader.

use ito_contracts::{Database, Host, writer};
use ito_domain::{
    Binding, BindingId, NetworkCapabilities,
    NetworkCapability::{Dht, OutboundTcp, Pex},
    NetworkConditions, NetworkContext, NetworkDenial, NetworkLimits, NetworkPolicy,
    NetworkSettings, SourcePrivacy,
};
use ito_ports::{acceptance::EngineService, store::StoreFailure};
use ito_runtime::{WorkerError, scheduler::Capacity};
use std::{sync::Barrier, thread};

fn settings(connections: u32) -> NetworkSettings {
    NetworkSettings::new(
        [OutboundTcp, Dht, Pex].into(),
        NetworkLimits::new(connections, 16384, 4096).expect("finite limits"),
    )
    .expect("valid settings")
}

fn context(privacy: SourcePrivacy) -> NetworkContext {
    NetworkContext {
        build: NetworkCapabilities::ALL,
        driver: NetworkCapabilities::ALL,
        probe: NetworkCapabilities::ALL,
        user: NetworkCapabilities::ALL,
        source: NetworkCapabilities::ALL,
        privacy,
        output_authorized: true,
    }
}

fn bind(host: &Host) -> Binding {
    let client = host.client(1);
    let receipt = host
        .service
        .submit(client.create(1, 10, 20))
        .expect("accept");
    let ready = host.snapshot(client.scope, receipt.task);
    let (sent, attempt) = host.dispatch(&ready, 1);
    host.observe(&sent, writer(attempt, 7));
    Binding {
        attempt,
        id: BindingId::new(7).expect("binding"),
    }
}

#[test]
fn an_edit_changes_eligibility_without_mutating_task_history_or_admitting_old_snapshots() {
    let db = Database::temporary();
    let host = db.create();
    let binding = bind(&host);
    let scope = host.client(1).scope;
    let task_id = binding.attempt.execution.task;
    let before = host.snapshot(scope, task_id);
    let totals = db.totals();
    let worker = host.network();
    let initial = worker.policy().expect("initial");
    assert_eq!(initial.policy(), &NetworkPolicy::initial());
    let current = worker
        .configure(&initial, settings(8), Default::default())
        .expect("open");
    let open = context(SourcePrivacy::Public);
    assert_eq!(
        worker.assess(&initial, binding, open),
        Err(StoreFailure::StalePlan.into())
    );
    let assessment = worker.assess(&current, binding, open).expect("eligible");
    assert_eq!(assessment.history(), host.history);
    assert_eq!(assessment.binding(), binding);
    assert_eq!(assessment.revision(), before.revision());
    assert_eq!(assessment.effective().settings(), settings(8));
    for privacy in [SourcePrivacy::Private, SourcePrivacy::Unknown] {
        let limited = worker
            .assess(&current, binding, context(privacy))
            .expect("narrowed");
        assert_eq!(
            limited.effective().denial(Dht),
            Some(NetworkDenial::Privacy)
        );
        assert_eq!(
            limited.effective().denial(Pex),
            Some(NetworkDenial::Privacy)
        );
        assert_eq!(limited.effective().denial(OutboundTcp), None);
    }
    let switching = NetworkConditions {
        switching: true,
        ..Default::default()
    };
    let changed = worker
        .configure(&current, settings(8), switching)
        .expect("withdraw");
    let restricted = worker.assess(&changed, binding, open).expect("switching");
    assert_eq!(restricted.effective().settings(), NetworkSettings::CLOSED);
    assert_eq!(
        restricted.effective().denial(OutboundTcp),
        Some(NetworkDenial::Switching)
    );
    assert_eq!(
        worker.configure(&current, settings(8), Default::default()),
        Err(StoreFailure::StalePlan.into())
    );
    assert_eq!(before, host.snapshot(scope, task_id));
    assert_eq!(db.totals(), totals);
    assert_eq!(host.scheduler.usage(), Ok(Capacity::default()));
    host.close();
}

#[test]
fn two_concurrent_host_edits_cannot_both_succeed_against_one_predecessor() {
    let db = Database::temporary();
    let host = db.create();
    let worker = host.network();
    let original = worker.policy().expect("initial");
    let barrier = Barrier::new(2);
    let replace = |limit| {
        barrier.wait();
        worker.configure(&original, settings(limit), Default::default())
    };
    let results = thread::scope(|scope| {
        let other = scope.spawn(|| replace(1));
        [replace(8), other.join().expect("second editor")]
    });
    let winner = worker.policy().expect("committed policy");
    assert_eq!(winner.policy().network_version().get(), 2);
    assert!(results.contains(&Ok(winner)));
    assert!(results.contains(&Err(StoreFailure::StalePlan.into())));
    assert_eq!(host.scheduler.usage(), Ok(Capacity::default()));
    host.close();
}

#[test]
fn a_restored_profile_starts_closed_and_rejects_even_a_matching_pre_restore_policy() {
    let backup = Database::temporary();
    let db = Database::temporary();
    let host = db.create();
    let binding = bind(&host);
    let worker = host.network();
    let original = worker.policy().expect("initial");
    worker
        .configure(&original, settings(8), Default::default())
        .expect("open");
    host.store.backup(&backup.path()).expect("copy database");
    host.close();

    let restored = backup.restore();
    let worker = restored.network();
    let current = worker.policy().expect("activated");
    assert_ne!(current.history(), original.history());
    assert_eq!(current.policy(), original.policy());
    assert_eq!(
        worker.configure(&original, settings(8), Default::default()),
        Err(StoreFailure::WrongEpoch.into())
    );
    let edited = worker
        .configure(&current, settings(1), Default::default())
        .expect("edit only");
    assert_eq!(
        worker.assess(&edited, binding, context(SourcePrivacy::Public)),
        Err(WorkerError::RecoveryRequired)
    );
    restored.close();
}
