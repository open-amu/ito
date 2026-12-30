//! Lossy progress is restricted to this grant and filter. Following a
//! different execution or polling it never advances the durable cursor.

use super::*;
use ito_domain::TaskId;
use ito_ports::watch::{Retention, STATUS_ROWS, StatusKey, TaskRange, VisibleStatus, WatchStore};

fn expected(view: &View, key: StatusKey) -> VisibleStatus {
    let record = view
        .rows()
        .iter()
        .find(|row| row.task == key.task)
        .expect("visible record")
        .clone();
    VisibleStatus { key, record }
}

#[test]
fn each_observation_has_its_own_exact_record_before_and_after_pruning() {
    let (db, host, client) = setup();
    let scope = client.scope;
    let watch = Watch::new(host.store.as_ref());
    let row = create(&host, client, 1);
    let stale = StatusKey::from(&host.snapshot(scope, row.task));
    let pause = host
        .service
        .submit(client.pause(2, row.task, row.control_version))
        .expect("pause");
    let paused = StatusKey::from(&host.snapshot(scope, row.task));
    let other = create(&host, client, 3);
    let later = StatusKey::from(&host.snapshot(scope, other.task));
    let all = view(&watch, client);
    assert_eq!(all.rows()[0].sequence, pause.sequence);
    assert_eq!(all.rows()[1].sequence, other.sequence);
    let cursor = all.cursor();
    let mut stream = watch.subscribe(scope, cursor, ALL).expect("subscribe");
    for retained in [3, 1, 0] {
        watch
            .prune(
                host.history,
                Retention {
                    seconds: u64::MAX,
                    bytes: retained * ito_ports::watch::EVENT_BYTES,
                },
            )
            .expect("prune");
        assert_eq!(db.totals().events, retained);
        let rows = stream
            .visible_statuses(scope, &[paused, later, paused, stale])
            .expect("current records");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].key, later);
        assert_eq!(rows[0].record, all.rows()[1]);
        assert_eq!(rows[1].key, paused);
        assert_eq!(rows[1].record, all.rows()[0]);
        assert_eq!(stream.last_applied(), cursor);
    }
}

#[test]
fn one_read_keeps_only_current_owned_keys_in_the_subscribed_range() {
    let (db, host, client) = setup();
    let scope = client.scope;
    let other = host.client(2);
    let observe = |caller: Client, request| {
        let receipt = create(&host, caller, request);
        StatusKey::from(&host.snapshot(caller.scope, receipt.task))
    };
    let before = observe(client, 1);
    let first = observe(client, 2);
    let hidden = observe(other, 3);
    let old = observe(client, 4);
    let end = observe(client, 5);
    let watch = Watch::new(host.store.as_ref());
    let range = Filter::Range(TaskRange::new(Some(first.task), Some(end.task)).expect("range"));
    let cursor = watch
        .snapshot(scope, range)
        .expect("snapshot")
        .into_view(scope)
        .expect("view")
        .cursor();
    let mut stream = watch.subscribe(scope, cursor, ONE).expect("subscribe");
    let paused = host
        .service
        .submit(client.pause(6, old.task, old.control_version))
        .expect("pause");
    let current = StatusKey::from(&host.snapshot(scope, old.task));
    let wrong_intent = StatusKey {
        control_version: old.control_version,
        ..current
    };
    let crossed = StatusKey {
        execution: current.execution,
        ..first
    };
    let absent = StatusKey {
        task: TaskId::new(77).expect("missing"),
        ..first
    };
    let keys = [
        before,
        first,
        hidden,
        old,
        end,
        current,
        crossed,
        absent,
        wrong_intent,
        first,
    ];
    let all = view(&watch, client);
    let latest = || vec![expected(&all, current), expected(&all, first)];
    let totals = db.totals();
    let signal = host.store.register().expect("generation");
    assert_eq!(stream.visible_statuses(scope, &keys), Ok(latest()));
    assert_eq!(
        stream.visible_statuses(scope, &[old, crossed, hidden, wrong_intent]),
        Ok(Vec::new())
    );
    assert_eq!(stream.last_applied(), cursor);
    let pending = stream.next_batch(scope, NOW).expect("scan").expect("pause");
    assert_eq!(pending.changes()[0].sequence, paused.sequence);
    let next = pending.cursor();
    assert_eq!(stream.visible_statuses(scope, &keys), Ok(latest()));
    assert_eq!(stream.last_applied(), cursor);
    assert_eq!(
        stream
            .latest_batch(scope)
            .expect("authorized")
            .expect("same batch")
            .cursor(),
        next
    );
    stream.acknowledge(scope, next).expect("saved");
    assert!(stream.latest_batch(scope).expect("acknowledged").is_none());
    assert_eq!(host.store.register(), Ok(signal));
    assert_eq!(db.totals(), totals);
}

#[test]
fn the_status_limit_never_uses_a_batch_slot_or_consumes_an_unacknowledged_change() {
    let (db, host, client) = setup();
    let scope = client.scope;
    let watch = Watch::new(host.store.as_ref());
    let cursor = view(&watch, client).cursor();
    let mut stream = watch.subscribe(scope, cursor, ALL).expect("subscribe");
    let keys: Vec<_> = (1..=65)
        .map(|request| {
            let receipt = create(&host, client, request);
            StatusKey::from(&host.snapshot(scope, receipt.task))
        })
        .collect();
    assert_eq!(STATUS_ROWS, 64);
    let all = view(&watch, client);
    assert_eq!(
        stream.visible_statuses(scope, &keys[1..]).expect("bounded"),
        keys[1..]
            .iter()
            .map(|&key| expected(&all, key))
            .collect::<Vec<_>>()
    );
    let pending = stream
        .next_batch(scope, NOW)
        .expect("scan")
        .expect("durable");
    assert_eq!(pending.changes().len(), 65);
    assert_eq!(pending.changes()[0].task, keys[0].task);
    let scanned = pending.cursor();
    assert_eq!(
        stream.visible_statuses(scope, &keys),
        Err(Storage(StoreFailure::QuotaExceeded))
    );
    assert_eq!(stream.last_applied(), cursor);
    assert_eq!(
        stream.next_batch(scope, NOW).err(),
        Some(Storage(StoreFailure::Closed))
    );
    let mut replay = watch
        .subscribe(scope, stream.last_applied(), ALL)
        .expect("resume");
    let again = replay
        .next_batch(scope, NOW)
        .expect("scan")
        .expect("all changes");
    assert_eq!(again.cursor(), scanned);
    assert_eq!(again.changes().len(), 65);
    assert_eq!(again.changes()[0].task, keys[0].task);
    assert_eq!(db.totals().events, 65);
}

#[test]
fn revocation_cancellation_and_expiration_close_the_status_read_even_without_any_keys() {
    let (_db, host, client) = setup();
    let scope = client.scope;
    let other = host.client(2);
    let watch = Watch::new(host.store.as_ref());
    let cursor = view(&watch, client).cursor();
    let subscribe = || watch.subscribe(scope, cursor, ONE).expect("subscribe");
    let mut expired = subscribe();
    let mut revoked = subscribe();
    let mut cancelled = subscribe();
    let mut queued = subscribe();
    let mut crossed = subscribe();
    let receipt = create(&host, client, 1);
    let own = StatusKey::from(&host.snapshot(scope, receipt.task));
    expired
        .next_batch(scope, NOW)
        .expect("scan")
        .expect("pending");
    assert_eq!(queued.poll_batch(scope, NOW), Ok(true));
    assert!(queued.latest_batch(scope).expect("authorized").is_some());
    queued.cancellation().cancel();
    cancelled.cancellation().cancel();
    assert_eq!(
        queued.latest_batch(scope).err(),
        Some(Storage(StoreFailure::Closed))
    );
    assert_eq!(
        cancelled.visible_statuses(scope, &[]),
        Err(Storage(StoreFailure::Closed))
    );
    assert_eq!(
        crossed.visible_statuses(other.scope, &[own]),
        Err(Storage(StoreFailure::Unauthorized))
    );
    watch
        .prune(
            host.history,
            Retention {
                seconds: u64::MAX,
                bytes: 0,
            },
        )
        .expect("prune");
    assert_eq!(
        expired.visible_statuses(scope, &[own]),
        Err(Storage(StoreFailure::CursorExpired))
    );
    host.store.revoke(scope.principal).expect("revoke");
    assert_eq!(
        revoked.visible_statuses(scope, &[]),
        Err(Storage(StoreFailure::Unauthorized))
    );
    for mut stream in [revoked, expired, cancelled, queued, crossed] {
        assert_eq!(
            stream.latest_batch(scope).err(),
            Some(Storage(StoreFailure::Closed))
        );
        assert_eq!(stream.last_applied(), cursor);
        assert_eq!(
            stream.visible_statuses(scope, &[own]),
            Err(Storage(StoreFailure::Closed))
        );
    }
}

#[test]
fn a_released_task_remains_visible_without_accepting_its_last_status() {
    let (_db, host, client) = setup();
    let scope = client.scope;
    let watch = Watch::new(host.store.as_ref());
    let receipt = create(&host, client, 1);
    let task = receipt.task;
    host.service
        .submit(client.remove(2, task, receipt.control_version))
        .expect("remove");
    let last = StatusKey::from(&host.snapshot(scope, task));
    let cursor = watch
        .snapshot(scope, Filter::Task(task))
        .expect("read")
        .into_view(scope)
        .expect("view")
        .cursor();
    let mut stream = watch.subscribe(scope, cursor, ALL).expect("subscribe");
    assert_eq!(
        stream.visible_statuses(scope, &[last]),
        Ok(vec![expected(&view(&watch, client), last)])
    );
    assert_eq!(
        host.recovery(&ito_contracts::Offline).release(task),
        Ok(true)
    );
    let (owner, tombstone) = watch.current(scope, task).expect("read").expect("owner");
    assert!(tombstone.released);
    let released = StatusKey::from(&owner);
    assert_eq!(
        released,
        StatusKey {
            revision: tombstone.revision,
            ..last
        }
    );
    assert_eq!(released.revision.get(), last.revision.get() + 1);
    assert_eq!(
        stream.visible_statuses(scope, &[last, released]),
        Ok(Vec::new())
    );
    let batch = stream
        .next_batch(scope, NOW)
        .expect("scan")
        .expect("release");
    assert_eq!(batch.changes(), &[tombstone]);
}

#[test]
fn checking_statuses_between_a_poll_and_its_delivery_keeps_filtered_batches_in_order() {
    let (db, host, client) = setup();
    let scope = client.scope;
    let watch = Watch::new(host.store.as_ref());
    let first = create(&host, client, 1);
    let mut local = watch
        .snapshot(scope, Filter::Task(first.task))
        .expect("one task")
        .into_view(scope)
        .expect("local view");
    let cursor = local.cursor();
    let mut stream = watch.subscribe(scope, cursor, ONE).expect("subscribe");
    assert!(stream.latest_batch(scope).expect("before poll").is_none());
    let hidden = create(&host, client, 2);
    let paused = host
        .service
        .submit(client.pause(3, first.task, first.control_version))
        .expect("pause");
    let current = StatusKey::from(&host.snapshot(scope, first.task));
    let outside = StatusKey::from(&host.snapshot(scope, hidden.task));
    let totals = db.totals();

    // Even the invisible change advances a real cursor. A timeout
    // must not return a previous unacknowledged change again.
    assert_eq!(stream.poll_batch(scope, NOW), Ok(true));
    assert_eq!(stream.visible_statuses(scope, &[outside]), Ok(Vec::new()));
    let gap = stream
        .latest_batch(scope)
        .expect("authorized")
        .expect("scanned hidden change");
    assert!(gap.changes().is_empty());
    assert_eq!(gap.cursor().scanned(), hidden.sequence.get());
    local.apply(gap).expect("advance");
    let earlier = local.cursor();
    assert_eq!(stream.poll_batch(scope, NOW), Ok(true));
    assert_eq!(
        stream.visible_statuses(scope, &[outside, current]),
        Ok(vec![expected(&view(&watch, client), current)])
    );
    let change = stream
        .latest_batch(scope)
        .expect("authorized")
        .expect("pause");
    assert_eq!(change.changes().len(), 1);
    assert_eq!(change.changes()[0].sequence, paused.sequence);
    local.apply(change).expect("apply");
    assert_eq!(stream.poll_batch(scope, NOW), Ok(false));
    assert!(stream.latest_batch(scope).expect("timeout").is_none());
    assert!(stream.next_batch(scope, NOW).expect("no replay").is_none());
    assert_eq!(stream.last_applied(), cursor);
    assert_eq!(
        stream.acknowledge(scope, local.cursor()),
        Err(Storage(StoreFailure::StalePlan))
    );
    stream
        .acknowledge(scope, earlier)
        .expect("acknowledge hidden change");
    stream
        .acknowledge(scope, local.cursor())
        .expect("acknowledge pause");
    assert_eq!(stream.last_applied(), local.cursor());
    assert_eq!(db.totals(), totals);
    let snapshot = watch
        .snapshot(scope, Filter::Task(first.task))
        .expect("snapshot")
        .into_view(scope)
        .expect("rebuild");
    assert_eq!(local, snapshot);
}
