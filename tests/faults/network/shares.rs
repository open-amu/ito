//! A new divisor cannot make a lost withdrawal into spare capacity. Stop
//! after issuance while the old writer or its new sibling still owes proof.

use super::{
    Database,
    inspection::{absent, inspect_only, observed},
    kill_at,
};
use ito_contracts::{Host, writer};
use ito_domain::{
    Binding, DomainError, NetworkCapabilities,
    NetworkCapability::{HttpTracker, OutboundTcp},
    NetworkContext, NetworkLimits, NetworkSettings, SourcePrivacy,
};
use ito_ports::{
    acceptance::EngineService,
    network::{
        NetworkAction, NetworkPhase, NetworkSessionSnapshot, NetworkSessionStore, NetworkStage,
        OtherBindings, SessionPlan,
    },
};
use ito_runtime::{
    NetworkProgress::{Ready, Restricted},
    Service,
};
use std::{env, num::NonZeroU8, path::Path};

#[path = "shares/issuer.rs"]
mod issuer;

const CLOSED: NetworkSettings = NetworkSettings::CLOSED;

fn limits(parts: u32) -> NetworkSettings {
    NetworkSettings::new(
        [OutboundTcp, HttpTracker].into(),
        NetworkLimits::new(Some(8 / parts), Some(65_536 / parts), Some(8192 / parts))
            .expect("finite"),
    )
    .expect("tracker")
}

fn snapshot(host: &Host, writer: Binding) -> NetworkSessionSnapshot {
    host.store
        .session_snapshot(host.history, writer)
        .expect("active binding")
}

fn issue(host: &Host, writer: Binding, opening: bool) -> NetworkAction {
    let current = snapshot(host, writer);
    let context = NetworkContext {
        build: NetworkCapabilities::ALL,
        driver: NetworkCapabilities::ALL,
        probe: NetworkCapabilities::ALL,
        source: NetworkCapabilities::ALL,
        user: NetworkCapabilities::ALL,
        privacy: SourcePrivacy::Public,
        output_authorized: opening,
    };
    let plan = SessionPlan::issue(
        host.history,
        &current.policy,
        &current.facts,
        writer,
        context,
        &current.status,
    )
    .expect("eligible")
    .expect("changed authority");
    host.store.commit_session(&plan).expect("reserve overlap");
    plan.next().action.clone()
}

fn confirm(host: &Host, sent: &NetworkAction) {
    let current = snapshot(host, sent.binding);
    let plan = SessionPlan::confirm(
        host.history,
        &current.policy,
        &current.facts,
        &current.status,
        &observed(sent),
    )
    .expect("exact observation");
    host.store.commit_session(&plan).expect("confirm");
}

fn activate(host: &Host, prepared: &NetworkAction) -> Result<NetworkAction, DomainError> {
    let current = snapshot(host, prepared.binding);
    let plan = SessionPlan::activate(&current.facts, &current.status, &observed(prepared))?;
    host.store.commit_session(&plan).expect("reserve budget");
    Ok(plan.next().action.clone())
}

fn divide(host: &Host, parts: u8) {
    let worker = host.network();
    let before = worker.policy().expect("policy");
    let after = worker
        .configure_shared(
            &before,
            limits(1),
            Default::default(),
            NonZeroU8::new(parts).expect("divisor"),
        )
        .expect("replace");
    assert_eq!(after.policy().budget_shares().get(), parts);
    assert_eq!(
        after.policy().network_version().get(),
        before.policy().network_version().get() + 1
    );
}

#[test]
fn a_killed_redistribution_needs_both_readbacks_before_widening() {
    if let Some(path) = env::var_os(issuer::DATABASE) {
        issuer::interrupt(Path::new(&path));
    }
    for activating in [false, true] {
        recover(activating);
    }
}

fn recover(activating: bool) {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let service = Service::per_task(host.store.clone(), &host.scheduler);
    let tasks = [1, 2].map(|id| {
        let receipt = service.submit(client.create(id, id, id)).expect("create");
        let (sent, attempt) = host.dispatch(&host.snapshot(client.scope, receipt.task), 1);
        host.observe(&sent, writer(attempt, id))
    });
    let [first, second] = tasks
        .each_ref()
        .map(|t| t.writers().bindings().next().expect("bound"));
    assert_ne!(
        first.attempt.execution.session,
        second.attempt.execution.session
    );
    let totals = db.totals();
    drop(service);
    host.close();
    let case = if activating { "activate" } else { "prepare" };
    let sequence = issuer::kill(&db, first, second, case);
    let host = db.reopen_after_kill();
    let old = snapshot(&host, first);
    let next = snapshot(&host, second);
    assert_eq!(old.facts.task, tasks[0]);
    assert_eq!(next.facts.task, tasks[1]);
    assert_eq!(old.policy.budget_shares().get(), 2);
    assert_eq!(old.policy.network_version().get(), 3);
    let contraction = old.status.latest.as_ref().expect("contraction");
    let entrant = next.status.latest.as_ref().expect("entrant");
    assert_eq!(contraction.phase, NetworkPhase::Unverified);
    assert_eq!(contraction.action.stage, NetworkStage::Prepare(limits(2)));
    assert_eq!(next.status.other_bindings, OtherBindings::Unverified);
    assert_eq!(next.status.last_issued.expect("issued").get(), sequence);
    if activating {
        assert_eq!(entrant.phase, NetworkPhase::Pending);
        assert_eq!(entrant.action.sequence.get(), sequence);
        assert!(matches!(entrant.action.stage, NetworkStage::Activate(_)));
    } else {
        assert_eq!(entrant.phase, NetworkPhase::Unverified);
        assert_eq!(contraction.action.sequence.get(), sequence);
        assert_eq!(entrant.action.stage, NetworkStage::Prepare(CLOSED));
    }
    inspect_only(&host, &next.status, Restricted(CLOSED));
    let mut stale = observed(&contraction.action);
    stale.actual = limits(1);
    assert_eq!(
        SessionPlan::confirm(host.history, &old.policy, &old.facts, &old.status, &stale),
        Err(DomainError::StaleExecution)
    );
    let missing = snapshot(&host, first);
    assert!(!missing.status.settled);
    assert_eq!(missing.status.latest, old.status.latest);
    assert!(!snapshot(&host, second).status.covers(&entrant.action));
    if !activating {
        assert_eq!(activate(&host, &entrant.action), Err(DomainError::NotReady));
    }
    inspect_only(&host, &missing.status, Ready(limits(2)));
    if !activating {
        confirm(
            &host,
            &activate(&host, &entrant.action).expect("second grant"),
        );
    }
    let grants = [first, second].map(|binding| {
        let state = snapshot(&host, binding).status;
        let grant = state.latest.as_ref().expect("grant").action.clone();
        assert!(state.covers(&grant));
        assert_eq!(grant.settings(), limits(2));
        grant
    });
    assert_eq!(db.totals(), totals);
    host.close();

    // A second open must preserve both lifetimes and discard their proof.
    let host = db.reopen();
    for grant in &grants {
        let state = snapshot(&host, grant.binding).status;
        let record = state.latest.expect("preserved assignment");
        assert_eq!(record.action, *grant);
        assert_eq!(record.phase, NetworkPhase::Unverified);
    }
    host.close();

    // Kill before the second writer confirms closure. Its old half is still
    // a possible live allocation, despite an entirely empty allocation view
    // for that writer and a requested divisor of one.
    let lost = issuer::kill(&db, first, second, "withdraw");
    let host = db.reopen_after_kill();
    let waiting = snapshot(&host, first);
    assert_eq!(waiting.policy.budget_shares().get(), 1);
    assert_eq!(waiting.policy.network_version().get(), 4);
    let preparation = &waiting.status.latest.as_ref().expect("waiting").action;
    assert_eq!(preparation.stage, NetworkStage::Prepare(limits(2)));
    inspect_only(&host, &waiting.status, Restricted(CLOSED));
    let missing = snapshot(&host, second);
    let withdrawal = missing.status.latest.as_ref().expect("closing");
    assert_eq!(withdrawal.phase, NetworkPhase::Pending);
    assert_eq!(withdrawal.action.sequence.get(), lost);
    assert_eq!(withdrawal.action.stage, NetworkStage::Prepare(CLOSED));
    let obligations: (bool, bool) = db
        .reader()
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM tracker_allocations WHERE binding_id=?1),
                EXISTS(SELECT 1 FROM network_waiting WHERE binding_id=?1)",
            [second.id.get()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("remaining obligation");
    assert_eq!(obligations, (false, true));
    absent(&host, &withdrawal.action, preparation);
    assert_eq!(snapshot(&host, second), missing);
    assert_eq!(
        SessionPlan::confirm(
            host.history,
            &missing.policy,
            &missing.facts,
            &missing.status,
            &observed(&grants[1])
        ),
        Err(DomainError::StaleExecution)
    );
    assert_eq!(activate(&host, preparation), Err(DomainError::NotReady));
    inspect_only(&host, &missing.status, Ready(CLOSED));
    let closed = snapshot(&host, second);
    assert_eq!(
        SessionPlan::confirm(
            host.history,
            &closed.policy,
            &closed.facts,
            &closed.status,
            &observed(&withdrawal.action)
        ),
        Err(DomainError::StaleExecution)
    );
    let wider = activate(&host, preparation).expect("both confirmed");
    assert_eq!(wider.settings(), limits(1));
    confirm(&host, &wider);
    assert!(snapshot(&host, first).status.covers(&wider));
    assert_eq!(db.totals(), totals);
    host.close();
    let host = db.reopen();
    let final_first = snapshot(&host, first);
    assert_eq!(final_first.facts.task, tasks[0]);
    assert_eq!(snapshot(&host, second).facts.task, tasks[1]);
    let record = final_first.status.latest.expect("preserved grant");
    assert_eq!(record.action, wider);
    assert_eq!(record.phase, NetworkPhase::Unverified);
    assert_eq!(db.totals(), totals);
    host.close();
}
