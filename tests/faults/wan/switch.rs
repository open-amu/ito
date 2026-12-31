//! Kill only after an established connection has been physically withdrawn.
//! Reopening the same profile must preserve the restriction, not the route.

use super::{super::*, Cut, action, read};
use ito_domain::{NetworkConditions, TaskId};
use ito_ports::network::{NetworkAction, NetworkSequence, NetworkStage, TrackerProtocol};
use std::io::{self, Read, Write};

fn restriction(scenario: &str) -> NetworkConditions {
    assert!(matches!(
        scenario,
        "switch" | "pause" | "metered" | "battery"
    ));
    NetworkConditions {
        switching: scenario == "switch",
        paused: scenario == "pause",
        metered: scenario == "metered",
        low_battery: scenario == "battery",
    }
}

// No other binding or policy edit intervenes between the two grants.
// Check the exact reconstruction against the live grant before the kill.
fn original(host: &Host, binding: Binding) -> NetworkAction {
    let origin = host
        .store
        .network_origin(host.history, binding)
        .expect("history")
        .expect("first preparation");
    assert_eq!(origin.stage, NetworkStage::Prepare(NetworkSettings::CLOSED));
    NetworkAction {
        sequence: NetworkSequence::new(origin.sequence.get().checked_add(1).expect("next"))
            .expect("activation"),
        stage: NetworkStage::Activate(origin.sequence),
        ..origin
    }
}

fn reject(t: &Trial<()>, old: &NetworkAction) {
    let key = t.task().confirmed_selection().expect("selection");
    assert!(matches!(
        t.driver.tracker_identity(old, key),
        Err(TrackerError::Forbidden | TrackerError::Cancelled)
    ));
}

fn withdraw(t: &Trial<()>, conditions: NetworkConditions) {
    let worker = t.host.network().with_drivers(&t.driver);
    let current = worker.policy().expect("current policy");
    let previous = current.policy().settings();
    let policy = worker
        .configure(&current, previous, conditions)
        .expect("restrict");
    assert_eq!(policy.policy().conditions(), conditions);
    let context = NetworkContext {
        build: NetworkCapabilities::ALL,
        user: NetworkCapabilities::ALL,
        source: NetworkCapabilities::ALL,
        driver: t.driver.network_capabilities().expect("tracker transport"),
        probe: NetworkCapabilities::ALL,
        privacy: SourcePrivacy::Public,
        output_authorized: true,
    };
    poll("close the old route", || {
        let target = worker.prepare(&policy, t.binding).expect("route");
        let step = worker.drive(&target, context).expect("physical withdrawal");
        (step == NetworkProgress::Ready(NetworkSettings::CLOSED)).then_some(())
    });
    let closed = read(t, &action(t));
    assert_eq!(closed.actual, NetworkSettings::CLOSED);
    assert_eq!(closed.connections, Default::default());
    assert!(!closed.listening && !closed.dht_authorized && !closed.port_mapping);
}

pub(super) fn interrupt(cut: &Cut, scenario: &str) -> ! {
    let trial = cut.attach(|driver| driver);
    let initial = policy(&trial, true);
    trial
        .driver
        .start_transfer(&trial.task())
        .expect("transfer");
    announce(&trial, &initial, TrackerProtocol::Http, 1);
    let old = action(&trial);
    assert_eq!(old, original(&trial.host, trial.binding));
    poll("live connection before withdrawal", || {
        assert_eq!(
            trial
                .driver
                .pump(trial.binding)
                .expect("active")
                .network_bytes,
            0
        );
        let live = read(&trial, &old);
        (live.connections.http_tracker == 1 && live.connections.tcp_out == 1).then_some(())
    });
    let mut gate = [0];
    io::stdin().read_exact(&mut gate).expect("peer handshake");
    assert_eq!(gate, [1]);
    withdraw(&trial, restriction(scenario));
    reject(&trial, &old);
    io::stdin().read_exact(&mut gate).expect("peer closed");
    assert_eq!(gate, [2]);
    cut.hold()
}

fn recover(storage: Profile, task_id: TaskId, scenario: &str) {
    let host = storage.database.reopen();
    assert!(!host.store.previously_clean());
    let client = host.client(1);
    let task = host.snapshot(client.scope, task_id);
    let prior = task.writers().bindings().next().expect("killed writer");
    let old = original(&host, prior);
    host.close();
    profile::allocation(&storage, None);
    let trial = profile::restart_route(&storage, task_id, |driver| driver);
    let current = trial.host.network().policy().expect("saved restriction");
    assert_eq!(current.policy().conditions(), restriction(scenario));
    assert_eq!(current.policy().settings(), old.policy.settings());
    reject(&trial, &old);
    withdraw(&trial, restriction(scenario));
    profile::allocation(&storage, None);
    policy(&trial, true);
    let fresh = action(&trial);
    assert_ne!(old.binding, fresh.binding);
    assert!(fresh.sequence > old.sequence);
    assert_eq!(read(&trial, &fresh).connections, Default::default());
    profile::allocation(&storage, Some(trial.binding));
    reject(&trial, &old);
    let key = trial.task().confirmed_selection().expect("fresh selection");
    assert!(trial.driver.tracker_identity(&fresh, key).is_ok());
    policy(&trial, false);
    profile::allocation(&storage, None);
    profile::owned(storage, trial).retire();
}

#[test]
fn isolated_wan_restarting_after_withdrawal_keeps_the_previous_grant_retired() {
    if !isolated() || std::env::var_os("ITO_WAN_NETEM").is_some() {
        return;
    }
    for scenario in ["switch", "pause", "metered", "battery"] {
        let leech = Peer::leech();
        let station = Station::http(&leech);
        let (storage, task_id) = profile::create(&[&station]);
        crash::kill_with(&storage, task_id, scenario, 0, |worker| {
            let mut advance = |step, ready: &dyn Fn() -> bool| {
                poll("handshake or disconnect", || {
                    assert!(worker.try_wait().expect("host").is_none());
                    ready().then_some(())
                });
                worker
                    .stdin
                    .as_mut()
                    .expect("gate")
                    .write_all(&[step])
                    .expect("observation");
            };
            advance(1, &|| leech.peer_id().is_some());
            advance(2, &|| leech.disconnected());
        });
        station.check(&leech);
        assert_eq!(leech.bytes(), 0);
        leech.finish();
        recover(storage, task_id, scenario);
    }
    eprintln!("ITO_LINK network_switch=passed");
}
