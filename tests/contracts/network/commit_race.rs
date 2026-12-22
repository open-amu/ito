//! Committing an activation makes its own row pending. A second writer
//! losing proof in that gap must still prevent the physical send.

#[path = "commit_race/changes.rs"]
mod changes;
#[path = "commit_race/proof.rs"]
mod proof;

use super::{
    driver::{Driver, sample},
    *,
};
use ito_domain::{CreateAttempt, TaskId};
use ito_ports::{
    delivery::{CreateEvidence, DeliverySnapshot, DeliveryStore},
    network::{
        NetworkAction, NetworkPhase, NetworkPlan, NetworkSessionSnapshot, NetworkSessionStore,
        NetworkStage, NetworkStatus, NetworkStore, OtherBindings, SessionPlan,
    },
    store::{CommitPlan, History},
};
use ito_runtime::{Network, NetworkProgress::Restricted};
use ito_sqlite::SqliteStore;

fn invalidate(store: &SqliteStore, history: History, binding: Binding) {
    let snapshot = store.session_snapshot(history, binding).expect("peer");
    let status = &snapshot.status;
    let previous = status.latest.as_ref().expect("prepared");
    assert_eq!(previous.phase, NetworkPhase::Confirmed);
    let lost = SessionPlan::invalidate(&snapshot.facts, status, &previous.action)
        .expect("withdraw another binding's proof");
    store.commit_session(&lost).expect("commit withdrawal");
}

#[test]
fn losing_another_confirmation_after_activation_commits_blocks_the_physical_send() {
    let db = Database::temporary();
    let host = db.create();
    let first = bind(&host);
    let second = bind_task(&host, 2, 11, 21, 8);
    let driver = Driver::new(&host);
    let worker = host.network().with_drivers(&driver);
    let public = context(SourcePrivacy::Public);
    let open = configure(&host, tcp(8));
    assert_eq!(
        sample(&worker, &open, first, public),
        Ok(Restricted(NetworkSettings::CLOSED))
    );
    driver::prepare_closed(&worker, &open, second, public);
    let prepared = driver.actions();
    let race = AfterCommit {
        store: &host.store,
        on_activation: &|| invalidate(&host.store, host.history, second),
    };
    let worker = Network::new(&race, host.history, &host.scheduler).with_drivers(&driver);
    let target = worker.prepare(&open, first).expect("fresh target");
    assert_eq!(
        worker.drive(&target, public),
        Err(StoreFailure::StalePlan.into())
    );
    assert_eq!(driver.actions(), prepared);
    assert_eq!(driver.inhibitions(), [first]);
    let status = host
        .store
        .network_status(host.history, first)
        .expect("activation");
    assert_eq!(status.other_bindings, OtherBindings::Unverified);
    let committed = status.latest.expect("send consumed");
    assert_eq!(committed.phase, NetworkPhase::Pending);
    assert_eq!(
        committed.action.stage,
        NetworkStage::Activate(prepared[0].sequence)
    );
    assert_eq!(host.scheduler.usage(), Ok(Capacity::default()));
    host.close();
}

#[test]
fn losing_a_peer_during_the_physical_call_inhibits_the_unsafely_widened_writer() {
    let db = Database::temporary();
    let host = db.create();
    let first = bind(&host);
    let second = bind_task(&host, 2, 11, 21, 8);
    let driver = Driver::new(&host);
    let worker = host.network().with_drivers(&driver);
    let public = context(SourcePrivacy::Public);
    let open = configure(&host, tcp(8));
    assert_eq!(
        sample(&worker, &open, first, public),
        Ok(Restricted(NetworkSettings::CLOSED))
    );
    driver::prepare_closed(&worker, &open, second, public);
    let withdraw = |action: &NetworkAction| {
        assert_eq!(action.settings(), tcp(8));
        invalidate(&host.store, host.history, second);
    };
    let driver = driver.during_send(&withdraw);
    let worker = host.network().with_drivers(&driver);
    assert_eq!(
        sample(&worker, &open, first, public),
        Err(StoreFailure::StalePlan.into())
    );
    assert_eq!(driver.actions().len(), 3);
    assert_eq!(driver.inhibitions(), [first]);
    let status = host
        .store
        .network_status(host.history, first)
        .expect("not published");
    assert!(!status.settled);
    assert_eq!(status.other_bindings, OtherBindings::Unverified);
    assert!(status.published < status.last_issued);
    let inhibited = status.latest.expect("lost proof");
    assert_eq!(inhibited.phase, NetworkPhase::Pending);
    assert_eq!(inhibited.overlap, NetworkSettings::CLOSED);
    assert_eq!(
        sample(&worker, &open, second, public),
        Ok(Restricted(NetworkSettings::CLOSED))
    );
    let after = host
        .store
        .network_status(host.history, second)
        .expect("still blocked");
    assert!(!after.settled);
    assert_eq!(after.other_bindings, OtherBindings::Waiting);
    assert_eq!(driver.actions().len(), 3);
    assert_eq!(host.scheduler.usage(), Ok(Capacity::default()));
    host.close();
}

struct AfterCommit<'a> {
    store: &'a SqliteStore,
    on_activation: &'a dyn Fn(),
}

impl NetworkSessionStore for AfterCommit<'_> {
    fn commit_session(&self, plan: &SessionPlan) -> Result<(), StoreFailure> {
        self.store.commit_session(plan)?;
        let record = plan.next();
        if record.phase == NetworkPhase::Pending
            && matches!(record.action.stage, NetworkStage::Activate(_))
        {
            (self.on_activation)();
        }
        Ok(())
    }

    fn session_snapshot(
        &self,
        history: History,
        binding: Binding,
    ) -> Result<NetworkSessionSnapshot, StoreFailure> {
        self.store.session_snapshot(history, binding)
    }

    fn network_status(
        &self,
        history: History,
        binding: Binding,
    ) -> Result<NetworkStatus, StoreFailure> {
        self.store.network_status(history, binding)
    }

    fn network_origin(
        &self,
        history: History,
        binding: Binding,
    ) -> Result<Option<NetworkAction>, StoreFailure> {
        self.store.network_origin(history, binding)
    }
}

impl NetworkStore for AfterCommit<'_> {
    fn network_policy(&self, history: History) -> Result<NetworkPolicy, StoreFailure> {
        self.store.network_policy(history)
    }

    fn commit_network(&self, plan: &NetworkPlan) -> Result<(), StoreFailure> {
        self.store.commit_network(plan)
    }

    fn network_ready(&self, history: History) -> Result<bool, StoreFailure> {
        self.store.network_ready(history)
    }
}

impl DeliveryStore for AfterCommit<'_> {
    type Ticket = <SqliteStore as DeliveryStore>::Ticket;

    fn delivery_snapshot(
        &self,
        history: History,
        task: TaskId,
    ) -> Result<Option<DeliverySnapshot>, StoreFailure> {
        self.store.delivery_snapshot(history, task)
    }

    fn persist(
        &self,
        history: History,
        plan: CommitPlan,
        ticket: Option<Self::Ticket>,
    ) -> Result<(), StoreFailure> {
        self.store.persist(history, plan, ticket)
    }

    fn claim_inventory(
        &self,
        history: History,
        attempt: CreateAttempt,
    ) -> Result<Option<Self::Ticket>, StoreFailure> {
        self.store.claim_inventory(history, attempt)
    }

    fn suspend(&self, ticket: Self::Ticket) -> Result<(), StoreFailure> {
        self.store.suspend(ticket)
    }

    fn defer(&self, ticket: Self::Ticket) -> Result<(), StoreFailure> {
        self.store.defer(ticket)
    }

    fn resume(&self, history: History, attempt: CreateAttempt) -> Result<(), StoreFailure> {
        self.store.resume(history, attempt)
    }

    fn relinquish(&self, ticket: Self::Ticket) -> Result<(), StoreFailure> {
        self.store.relinquish(ticket)
    }

    fn pending(&self, history: History, task: TaskId) -> Result<Vec<CreateAttempt>, StoreFailure> {
        self.store.pending(history, task)
    }

    fn isolate(&self, history: History, evidence: CreateEvidence) -> Result<(), StoreFailure> {
        self.store.isolate(history, evidence)
    }
}
