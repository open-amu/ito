//! Inject a commit at the registration/scan boundary or at timeout without relying on wall time.

use std::{
    cell::Cell,
    sync::atomic::{AtomicBool, Ordering},
};

use super::*;
use ito_domain::{Task, TaskId};
use ito_ports::{
    acceptance::Scope,
    store::History,
    watch::{Capacity, Projection, Pruned, Retention, Scan, SnapshotRows, StatusKey, WatchStore},
};

enum AtWait<'a> {
    LostCommit,
    Revoke,
    Close(&'a AtomicBool),
}

// Delegate authorization and ordering to the real store. The wait hook
// models a lost notification by returning a timeout after a durable commit.
struct WaitProbe<'a> {
    inject: AtWait<'a>,
    host: &'a Host,
    client: Client,
    registered: Cell<Option<u64>>,
    waits: Cell<u32>,
}

impl WatchStore for WaitProbe<'_> {
    fn watch_capacity(&self) -> &Capacity {
        self.host.store.watch_capacity()
    }

    fn register(&self) -> Result<u64, StoreFailure> {
        let generation = self.host.store.register()?;
        self.registered.set(Some(generation));
        Ok(generation)
    }

    fn wait(&self, registered: u64, timeout: Duration) -> Result<(), StoreFailure> {
        assert_eq!(self.registered.get(), Some(registered));
        assert_eq!(timeout, Duration::from_secs(1));
        self.waits.set(self.waits.get() + 1);
        match self.inject {
            AtWait::Close(closing) => {
                create(self.host, self.client, 1);
                closing.store(true, Ordering::Release);
                self.wake();
            }
            AtWait::LostCommit => {
                create(self.host, self.client, 1);
            }
            AtWait::Revoke => self
                .host
                .store
                .revoke(self.client.scope.principal)
                .expect("revoke"),
        }
        Ok(())
    }

    fn current(
        &self,
        scope: Scope,
        task: TaskId,
    ) -> Result<Option<(Task, Projection)>, StoreFailure> {
        self.host.store.current(scope, task)
    }

    fn snapshot(&self, scope: Scope, filter: Filter) -> Result<SnapshotRows, StoreFailure> {
        self.host.store.snapshot(scope, filter)
    }

    fn partition(
        &self,
        scope: Scope,
        start: Option<TaskId>,
    ) -> Result<(SnapshotRows, Option<TaskId>), StoreFailure> {
        self.host.store.partition(scope, start)
    }

    fn validate_cursor(&self, scope: Scope, scanned: u64) -> Result<u64, StoreFailure> {
        self.host.store.validate_cursor(scope, scanned)
    }

    fn scan(
        &self,
        scope: Scope,
        filter: Filter,
        after: u64,
        limit: NonZeroU16,
    ) -> Result<Scan, StoreFailure> {
        assert!(self.registered.get().is_some());
        self.host.store.scan(scope, filter, after, limit)
    }

    fn visible_statuses(
        &self,
        scope: Scope,
        filter: Filter,
        scanned: u64,
        keys: &[StatusKey],
    ) -> Result<Vec<StatusKey>, StoreFailure> {
        self.host
            .store
            .visible_statuses(scope, filter, scanned, keys)
    }

    fn prune(&self, history: History, retention: Retention) -> Result<Pruned, StoreFailure> {
        self.host.store.prune(history, retention)
    }

    fn wake(&self) {
        self.host.store.wake();
    }
}

#[test]
fn closing_the_profile_during_a_poll_discards_its_reply_and_returns_the_subscription_slot() {
    let (_db, host, client) = setup();
    let scope = client.scope;
    let closing = AtomicBool::new(false);
    let probe = WaitProbe {
        inject: AtWait::Close(&closing),
        host: &host,
        client,
        registered: Cell::new(None),
        waits: Cell::new(0),
    };
    let cursor = view(&Watch::new(&host.store), client).cursor();
    let mut stream = Watch::new(&probe)
        .subscribe(scope, cursor, ONE)
        .expect("subscribe")
        .until_close(&closing);
    let slots = (0..15)
        .map(|_| probe.watch_capacity().subscription().expect("remaining"))
        .collect::<Vec<_>>();
    assert!(probe.watch_capacity().subscription().is_err());
    assert_eq!(
        stream.next_batch(scope, Duration::MAX).err(),
        Some(Storage(StoreFailure::Closed))
    );
    assert_eq!(stream.last_applied(), cursor);
    assert_eq!(probe.waits.get(), 1);
    assert!(probe.watch_capacity().subscription().is_ok());
    drop(slots);
}

#[test]
fn a_lost_wakeup_is_repaired_by_the_timeout_scan_in_the_same_poll() {
    let (_db, host, client) = setup();
    let scope = client.scope;
    let lost = WaitProbe {
        inject: AtWait::LostCommit,
        host: &host,
        client,
        registered: Cell::new(None),
        waits: Cell::new(0),
    };
    let watch = Watch::new(&lost);
    let cursor = watch
        .snapshot(scope, Filter::All)
        .expect("snapshot")
        .finish(scope)
        .expect("empty");
    let mut stream = watch.subscribe(scope, cursor, ONE).expect("subscribe");
    let change = stream
        .next_batch(scope, Duration::MAX)
        .expect("poll")
        .expect("repaired");
    assert_eq!(lost.waits.get(), 1);
    assert_eq!(change.cursor().scanned(), 1);
    assert_eq!(change.changes()[0].creation, CreationStage::Ready);
}

#[test]
fn commits_revocations_and_close_each_invalidate_the_generation_used_by_waiters() {
    let (_db, host, client) = setup();
    let before = host.store.register().expect("register");
    create(&host, client, 1);
    let after = host.store.register().expect("commit");
    assert_ne!(before, after);
    host.store.revoke(client.scope.principal).expect("revoke");
    let revoked = host.store.register().expect("revocation");
    assert_ne!(after, revoked);
    let store = host.store.clone();
    host.close();
    assert_ne!(store.register().expect("closed generation"), revoked);
    assert_eq!(
        store.validate_cursor(client.scope, 0),
        Err(StoreFailure::Closed)
    );
}

#[test]
fn revocation_during_a_wait_rechecks_the_grant_before_returning_any_new_result() {
    let (_db, host, client) = setup();
    let scope = client.scope;
    let probe = WaitProbe {
        inject: AtWait::Revoke,
        host: &host,
        client,
        registered: Cell::new(None),
        waits: Cell::new(0),
    };
    let watch = Watch::new(&probe);
    let cursor = watch
        .snapshot(scope, Filter::All)
        .expect("snapshot")
        .finish(scope)
        .expect("empty");
    let mut stream = watch.subscribe(scope, cursor, ONE).expect("subscribe");
    assert_eq!(
        stream.next_batch(scope, Duration::MAX).err(),
        Some(Storage(StoreFailure::Unauthorized))
    );
    assert_eq!(probe.waits.get(), 1);
    assert_eq!(stream.last_applied(), cursor);
    assert_eq!(
        stream.next_batch(scope, NOW).err(),
        Some(Storage(StoreFailure::Closed))
    );
}
