//! Real bindings allow the tests to move task ownership independently of
//! policy transactions and to prove that the two coordination paths agree.

mod activation;
mod budget;
mod connections;
mod eligibility;
mod history;
mod inspection;
mod ipv6;
mod outcome;
mod permissions;
mod publication;
mod rates;
mod unlimited;
mod validation;

use crate::{
    SqliteStore,
    network::tests::{FixedClock, create, existing, original},
};
use ito_domain::{
    Binding, BindingId, CreateAttempt, Download, InstanceEpoch, InstanceId, NetworkCapabilities,
    NetworkCapability::{Dht, OutboundTcp, Pex},
    NetworkConditions, NetworkContext, NetworkLimits, NetworkPolicy, NetworkSettings, OutputId,
    RequestId, Session, SourceId, SourcePrivacy,
};
use ito_ports::{
    acceptance::{AcceptanceStore, Admission, Assignment, Command, Create, PrincipalId, Request},
    delivery::{DeliverySnapshot, DeliveryStore},
    network::{
        NetworkAction, NetworkConnections, NetworkPlan, NetworkReadback, NetworkSessionStore,
        NetworkStatus, NetworkStore, OtherBindings, SessionPlan,
    },
    store::CommitPlan,
};
use std::{num::NonZeroU32, path::Path};

// Synthetic historical samples created on the current format need the
// same frontier that the upgrade captured for the pinned v16 fixture.
fn mark_prior_sends(db: &rusqlite::Connection) -> crate::Result<()> {
    crate::network::tests::validation::inject(
        db,
        "retain_network_cutover",
        "DELETE FROM network_cutover",
    )?;
    crate::network::initialize(db)
}

fn bind(store: &SqliteStore, number: u64) -> Binding {
    let scope = store
        .authorize(PrincipalId::new(number).expect("principal"))
        .expect("authorize");
    let request = Create {
        request: RequestId::new(1).expect("request"),
        download: Download {
            source: SourceId::new(number).expect("source"),
            output: OutputId::new(number).expect("output"),
        },
    };
    let input = Request {
        scope,
        window: store
            .issue_window(scope, NonZeroU32::new(10).expect("ttl"))
            .expect("window"),
        command: Command::Create(request),
    };
    let Admission::Create {
        task, execution, ..
    } = store.prepare(input.clone()).expect("reserve")
    else {
        unreachable!("new task");
    };
    let session = Session {
        instance: InstanceId::new(2).expect("instance"),
        epoch: InstanceEpoch::new(3).expect("session"),
    };
    store
        .commit(
            input,
            CommitPlan::create(
                request,
                Assignment {
                    task,
                    execution,
                    session,
                },
            ),
        )
        .expect("create");
    let ready = store
        .delivery_snapshot(original(), task)
        .expect("ready")
        .expect("task");
    let attempt = CreateAttempt {
        execution: ready.task.execution(),
        number: ready.next.expect("next delivery"),
    };
    let dispatch = CommitPlan::dispatch(&ready.task, attempt).expect("dispatch");
    let binding = Binding {
        id: BindingId::new(number).expect("binding"),
        attempt,
    };
    let incoming = CommitPlan::bind(dispatch.next(), binding).expect("bind");
    store
        .commit_transition(original(), dispatch)
        .expect("save dispatch");
    store
        .commit_transition(original(), incoming)
        .expect("save reply");
    binding
}

fn configure(store: &SqliteStore, connections: u32) -> NetworkPolicy {
    let current = store.network_policy(store.history).expect("policy");
    let requested = NetworkSettings::new(
        [OutboundTcp, Dht, Pex].into(),
        NetworkLimits::new(Some(connections), Some(2048), Some(1024)).expect("limits"),
    )
    .expect("absolute settings");
    let plan = NetworkPlan::configure(
        store.history,
        &current,
        requested,
        NetworkConditions::default(),
    )
    .expect("configure")
    .expect("version change");
    store.commit_network(&plan).expect("save intent");
    plan.next().clone()
}

fn open(path: &Path) -> SqliteStore {
    let store = SqliteStore::open(path, create(), FixedClock).expect("create profile");
    configure(&store, 4);
    store
}

fn status(store: &SqliteStore, binding: Binding) -> NetworkStatus {
    store
        .network_status(store.history, binding)
        .expect("status")
}

fn facts(store: &SqliteStore, binding: Binding) -> DeliverySnapshot {
    store
        .delivery_snapshot(store.history, binding.attempt.execution.task)
        .expect("snapshot")
        .expect("task")
}

fn context(privacy: SourcePrivacy) -> NetworkContext {
    NetworkContext {
        build: NetworkCapabilities::ALL,
        driver: NetworkCapabilities::ALL,
        probe: NetworkCapabilities::ALL,
        source: NetworkCapabilities::ALL,
        user: NetworkCapabilities::ALL,
        privacy,
        output_authorized: true,
    }
}

fn issue(store: &SqliteStore, binding: Binding, privacy: SourcePrivacy) -> SessionPlan {
    let policy = store.network_policy(store.history).expect("policy");
    SessionPlan::issue(
        store.history,
        &policy,
        &facts(store, binding),
        binding,
        context(privacy),
        &status(store, binding),
    )
    .expect("plan")
    .expect("changed")
}

fn send(store: &SqliteStore, binding: Binding, privacy: SourcePrivacy) -> NetworkAction {
    let plan = issue(store, binding, privacy);
    store.commit_session(&plan).expect("reserve send");
    plan.next().action.clone()
}

fn observed(action: &NetworkAction) -> NetworkReadback {
    let actual = action.settings();
    NetworkReadback {
        action: action.clone(),
        actual,
        dht_authorized: actual.capabilities().contains(Dht),
        listening: actual
            .capabilities()
            .contains(ito_domain::NetworkCapability::Listen),
        port_mapping: false,
        connections: NetworkConnections::default(),
    }
}

fn activation(store: &SqliteStore, prepared: &NetworkAction) -> SessionPlan {
    SessionPlan::activate(
        &facts(store, prepared.binding),
        &status(store, prepared.binding),
        &observed(prepared),
    )
    .expect("published preparation")
}

fn activate(store: &SqliteStore, prepared: &NetworkAction) -> NetworkAction {
    let plan = activation(store, prepared);
    store.commit_session(&plan).expect("activate");
    let active = &plan.next().action;
    store
        .commit_session(&confirm(store, active))
        .expect("confirm activation");
    active.clone()
}

fn confirm(store: &SqliteStore, action: &NetworkAction) -> SessionPlan {
    SessionPlan::confirm(
        store.history,
        &action.policy,
        &facts(store, action.binding),
        &status(store, action.binding),
        &observed(action),
    )
    .expect("confirm")
}
