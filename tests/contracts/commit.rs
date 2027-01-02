//! Separate planning from submission to force a race at the transaction boundary.

use ito_contracts::{Client, Database, Host, Totals};
use ito_engine::plan_create;
use ito_ports::{
    acceptance::{AcceptanceStore, Admission, Assignment, Command, EngineService, Request},
    delivery::{CreateEvidence::OutcomeUnknown, DeliveryStore},
    store::{CommitPlan, StoreFailure},
};
use ito_sqlite::StoreError;

fn plan(host: &Host, client: Client) -> (Request, CommitPlan) {
    let request = client.create(10, 20, 30);
    let admission = host
        .store
        .prepare(request.clone())
        .expect("read preconditions");
    let (
        Command::Create(create),
        Admission::Create {
            task,
            execution,
            claim,
        },
    ) = (request.command.clone(), admission)
    else {
        unreachable!("fresh fixture must admit a create");
    };
    let assignment = Assignment {
        task,
        execution,
        session: host.session,
    };
    let proposal = plan_create(create, assignment, None, claim).expect("eligible");
    (request, proposal)
}

#[test]
fn revocation_and_expiry_are_checked_again_on_the_writer() {
    let db = Database::temporary();
    let host = db.create();
    let a = host.client(1);
    let b = host.client(2);
    let (first, revoked) = plan(&host, a);
    let (second, expired) = plan(&host, b);

    host.store.revoke(a.scope.principal).expect("revoke");
    db.advance(10);
    assert_eq!(
        host.store.commit(first, revoked),
        Err(StoreFailure::Unauthorized)
    );
    assert_eq!(
        host.store.commit(second, expired),
        Err(StoreFailure::RequestExpired)
    );
    assert_eq!(db.totals(), Totals::default());
}

#[test]
fn a_plan_cannot_be_substituted_for_another_command_or_bypass_acceptance() {
    let db = Database::temporary();
    let host = db.create();
    let owner = host.client(1);
    let (request, proposal) = plan(&host, owner);

    assert_eq!(
        host.store
            .commit(owner.create(10, 21, 30), proposal.clone()),
        Err(StoreFailure::InvalidPlan)
    );
    assert!(matches!(
        host.store.commit_transition(host.history, proposal.clone()),
        Err(StoreError::InvalidPlan)
    ));
    assert_eq!(db.totals(), Totals::default());

    let accepted = host
        .service
        .submit(request.clone())
        .expect("another caller wins");
    db.advance(10);
    // Even a delayed writer must resolve the replay before checking time or resources.
    assert_eq!(host.store.commit(request, proposal), Ok(accepted));
    assert_eq!(db.totals(), Totals::created(1));
}

#[test]
fn removal_planned_before_dispatch_must_reload_the_pending_writer_obligation() {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let accepted = host
        .service
        .submit(client.create(10, 20, 30))
        .expect("accept");
    let remove = client.remove(11, accepted.task, accepted.control_version);
    let ready = host.snapshot(client.scope, accepted.task);
    let Command::Remove(command) = remove.command else {
        unreachable!("fixture creates a remove");
    };
    let stale = CommitPlan::remove(&ready, command).expect("plan before dispatch");
    let (sent, attempt) = host.dispatch(&ready, 1);

    assert_eq!(
        host.store.commit(remove.clone(), stale),
        Err(StoreFailure::StalePlan)
    );
    assert_eq!(host.snapshot(client.scope, accepted.task), sent);
    assert_eq!(
        host.service.receipt(client.scope, command.request),
        Ok(None)
    );
    host.service
        .submit(remove)
        .expect("replan against dispatch");
    assert_eq!(
        host.store
            .claim_inventory(host.history, attempt)
            .expect("cannot prove absence while the call is in flight"),
        None
    );
    let removed = host.snapshot(client.scope, accepted.task);
    let lost = host.observe(&removed, OutcomeUnknown(attempt));
    let ticket = host
        .store
        .claim_inventory(host.history, attempt)
        .expect("read obligations")
        .expect("timeout enables inventory");
    assert_eq!(ticket.revision(), lost.revision().get());
}

#[test]
fn a_changed_quota_rejects_a_prepared_creation_but_preserves_replay_and_removal() {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let (request, plan) = plan(&host, client);
    let owner = client.scope.principal;
    host.store
        .set_claim_limit(owner, Some(0))
        .expect("freeze new claims");
    assert_eq!(
        host.store.commit(request.clone(), plan),
        Err(StoreFailure::QuotaExceeded)
    );
    host.store
        .set_claim_limit(owner, Some(1))
        .expect("allow one claim");
    let receipt = host.service.submit(request.clone()).expect("first claim");
    assert_eq!(host.service.submit(request), Ok(receipt));
    host.service
        .submit(client.remove(11, receipt.task, receipt.control_version))
        .expect("allow removal");
    let another = client.create(12, 20, 31);
    assert_eq!(
        host.store.prepare(another.clone()),
        Err(StoreFailure::QuotaExceeded)
    );
    host.store
        .set_claim_limit(owner, None)
        .expect("remove limit");
    host.service.submit(another).expect("fresh claim");
}
