//! Inject a commit at the registration/scan boundary or at timeout without relying on wall time.

#[path = "wake/pages.rs"]
mod pages;

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU32, Ordering},
};

use super::*;
use ito_domain::{Task, TaskId};
use ito_ports::{
    acceptance::Scope,
    store::History,
    watch::{
        Capacity, Projection, Pruned, Retention, Scan, SnapshotRows, StatusKey, TaskRange,
        WatchStore,
    },
};

enum AtWait {
    LostCommit,
    Revoke,
    Close(Arc<AtomicBool>),
    Pages(Arc<pages::Pages>),
}

// Delegate authorization and ordering to the real store. The wait hook
// models a lost notification by returning a timeout after a durable commit.
struct WaitProbe {
    inject: AtWait,
    host: Host,
    client: Client,
    registered: Mutex<Option<u64>>,
    waits: AtomicU32,
    busy: AtomicBool,
}

impl WaitProbe {
    fn new(host: Host, client: Client, inject: AtWait) -> Self {
        Self {
            inject,
            host,
            client,
            registered: Mutex::default(),
            waits: AtomicU32::default(),
            busy: AtomicBool::default(),
        }
    }

    fn check_busy(&self) -> Result<(), StoreFailure> {
        if self.busy.swap(false, Ordering::Relaxed) {
            return Err(StoreFailure::Busy);
        }
        Ok(())
    }
}

impl WatchStore for WaitProbe {
    fn watch_capacity(&self) -> &Capacity {
        self.host.store.watch_capacity()
    }

    fn register(&self) -> Result<u64, StoreFailure> {
        let generation = self.host.store.register()?;
        *self.registered.lock().expect("registered") = Some(generation);
        Ok(generation)
    }

    fn wait(&self, registered: u64, timeout: Duration) -> Result<(), StoreFailure> {
        assert_eq!(
            *self.registered.lock().expect("registered"),
            Some(registered)
        );
        assert_eq!(timeout, Duration::from_secs(1));
        self.waits.fetch_add(1, Ordering::Relaxed);
        match &self.inject {
            AtWait::Pages(_) => panic!("building the list must not wait for another event"),
            AtWait::Close(closing) => {
                create(&self.host, self.client, 1);
                closing.store(true, Ordering::Release);
                self.wake();
            }
            AtWait::LostCommit => {
                create(&self.host, self.client, 1);
            }
            AtWait::Revoke => self
                .host
                .store
                .revoke(self.client.scope.principal)
                .expect("revoke"),
        }
        Ok(())
    }

    fn check_grant(&self, scope: Scope) -> Result<(), StoreFailure> {
        self.host.store.check_grant(scope)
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
        range: TaskRange,
    ) -> Result<(SnapshotRows, Option<TaskId>), StoreFailure> {
        let (mut page, mut next) = self.host.store.partition(scope, range)?;
        if let AtWait::Pages(pages) = &self.inject {
            if let Some(second) = page.rows.get(1) {
                next = Some(second.task);
                page.rows.truncate(1);
            }
            pages.read(self, &page, next);
        }
        Ok((page, next))
    }

    fn validate_cursor(&self, scope: Scope, scanned: u64) -> Result<u64, StoreFailure> {
        self.check_busy()?;
        self.host.store.validate_cursor(scope, scanned)
    }

    fn scan(
        &self,
        scope: Scope,
        filter: Filter,
        after: u64,
        limit: NonZeroU16,
    ) -> Result<Scan, StoreFailure> {
        // Catch-up during a build scans a bounded suffix without waiting.
        // Polling the resulting stream still registers before its first scan.
        if !matches!(self.inject, AtWait::Pages(_)) || limit == ALL {
            assert!(self.registered.lock().expect("registered").is_some());
        }
        self.host.store.scan(scope, filter, after, limit)
    }

    fn visible_statuses(
        &self,
        scope: Scope,
        filter: Filter,
        scanned: u64,
        keys: &[StatusKey],
    ) -> Result<Vec<ito_ports::watch::VisibleStatus>, StoreFailure> {
        self.check_busy()?;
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
    let closing = Arc::new(AtomicBool::new(false));
    let probe = WaitProbe::new(host, client, AtWait::Close(Arc::clone(&closing)));
    let cursor = view(&Watch::new(&probe.host.store), client).cursor();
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
    assert_eq!(probe.waits.load(Ordering::Relaxed), 1);
    assert!(probe.watch_capacity().subscription().is_ok());
    drop(slots);
}

#[test]
fn a_lost_wakeup_is_repaired_by_the_timeout_scan_in_the_same_poll() {
    let (_db, host, client) = setup();
    let scope = client.scope;
    let lost = WaitProbe::new(host, client, AtWait::LostCommit);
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
    assert_eq!(lost.waits.load(Ordering::Relaxed), 1);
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
    let probe = WaitProbe::new(host, client, AtWait::Revoke);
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
    assert_eq!(probe.waits.load(Ordering::Relaxed), 1);
    assert_eq!(stream.last_applied(), cursor);
    assert_eq!(
        stream.next_batch(scope, NOW).err(),
        Some(Storage(StoreFailure::Closed))
    );
}

#[test]
fn a_shared_stream_keeps_its_queued_batch_across_busy_reads_and_acknowledgments() {
    let (_db, host, client) = setup();
    let scope = client.scope;
    let start = view(&Watch::new(&host.store), client).cursor();
    let probe = Arc::new(WaitProbe::new(host, client, AtWait::LostCommit));
    let mut shared = Watch::subscribe_shared(Arc::clone(&probe), Arc::default(), scope, start, ONE)
        .expect("shared");
    let mut borrowed = Watch::new(&*probe)
        .subscribe(scope, start, ONE)
        .expect("borrowed");
    let first = create(&probe.host, client, 1);
    let second = create(&probe.host, client, 2);
    let busy = || probe.busy.store(true, Ordering::Relaxed);
    let refused = Storage(StoreFailure::Busy);
    busy();
    assert_eq!(borrowed.poll_batch(scope, NOW), Err(refused));
    assert_eq!(
        borrowed.poll_batch(scope, NOW),
        Err(Storage(StoreFailure::Closed))
    );
    busy();
    assert_eq!(shared.poll_batch(scope, NOW), Err(refused));
    assert_eq!(shared.poll_batch(scope, NOW), Ok(true));
    busy();
    assert_eq!(shared.visible_statuses(scope, &[]), Err(refused));
    assert_eq!(shared.visible_statuses(scope, &[]), Ok(Vec::new()));
    busy();
    assert_eq!(shared.latest_batch(scope).err(), Some(refused));
    let saved = shared
        .latest_batch(scope)
        .expect("again")
        .expect("queued")
        .cursor();
    assert_eq!(saved.scanned(), first.sequence.get());
    busy();
    assert_eq!(shared.acknowledge(scope, saved), Err(refused));
    assert_eq!(shared.last_applied(), start);
    assert_eq!(shared.acknowledge(scope, saved), Ok(()));
    assert_eq!(shared.acknowledge(scope, saved), Ok(()));
    let next = shared.next_batch(scope, NOW).expect("poll").expect("new");
    assert_eq!(next.cursor().scanned(), second.sequence.get());
    probe.host.store.revoke(scope.principal).expect("revoke");
    assert_eq!(
        shared.latest_batch(scope).err(),
        Some(Storage(StoreFailure::Unauthorized))
    );
    assert_eq!(
        shared.poll_batch(scope, NOW),
        Err(Storage(StoreFailure::Closed))
    );
    assert_eq!(shared.last_applied(), saved);
}
