//! A slow subscriber still sees each seal in order. Only its current
//! revision can carry a picker, and a new grant starts with a full list.

use super::*;
use crate::{Activity, Filter, ListUpdate, Subscription, TaskView, VerifiedBytes};
use ito_runtime::{Watch, watch::View};
use std::num::NonZeroU16;

const FULL: VerifiedBytes = VerifiedBytes {
    bytes: PIECE as u64,
    wanted: PIECE as u64,
};

fn sealed(app: &ProfileClient) -> TaskId {
    let task = complete(app);
    eventually(|| {
        published_picker(app, task).is_some_and(|status| {
            status.activity == Activity::Idle && status.verified == Some(FULL)
        })
    });
    task
}

fn full(stream: &Subscription) -> Vec<TaskView> {
    let Some(ListUpdate::Full(rows)) = stream.next(Duration::ZERO).expect("list") else {
        panic!("first delivery must replace the list");
    };
    rows
}

fn snapshot(app: &ProfileClient, filter: Filter) -> View {
    Watch::new(&*app.shared.store)
        .snapshot(app.scope(), filter)
        .expect("snapshot")
        .into_view(app.scope())
        .expect("view")
}

fn assert_picker(view: &TaskView, current: &crate::Projection) {
    assert_eq!(&view.record, current);
    assert_eq!(view.status.activity, Activity::Idle);
    assert_eq!(view.status.verified, Some(FULL));
    let traffic = view.status.traffic.expect("offline counters");
    let totals = view.status.sharing.totals.expect("counters");
    assert_eq!((totals.downloaded_bytes(), totals.uploaded_bytes()), (0, 0));
    assert_eq!(
        (
            traffic.download_bytes_per_second,
            traffic.upload_bytes_per_second
        ),
        (0, 0)
    );
}

#[test]
fn a_slow_subscriber_gets_current_progress_but_replays_each_seal_in_order() {
    let (_sessions, _temp, host, app) = profile();
    let managed = app.subscribe(Filter::All).expect("subscribe");
    assert!(full(&managed).is_empty());
    let watch = Watch::new(&*app.shared.store);
    let scope = app.scope();
    let mut local = snapshot(&app, Filter::All);
    let start = local.cursor();
    let mut slow = watch
        .subscribe(scope, start, NonZeroU16::MIN)
        .expect("replay");
    let task = sealed(&app);
    let latest = snapshot(&app, Filter::All);
    let [current] = latest.rows() else {
        panic!("one completed task");
    };
    assert_eq!(current.task, task);
    assert_eq!(current.completion(), Some(AllVerified));
    assert_eq!(slow.last_applied(), start);

    let mut delivered = Vec::new();
    while delivered.len() < current.revision.get() as usize {
        let Some(ListUpdate::Changed(rows)) = managed.next(Duration::ZERO).expect("backlog") else {
            panic!("missing revisions");
        };
        assert!(!rows.is_empty());
        for row in rows {
            if row.record == *current {
                assert_picker(&row, current);
            } else {
                assert_eq!(row.status.traffic, None);
                assert_eq!(row.status.verified, row.record.progress.map(Into::into));
            }
            delivered.push(row.record);
        }
    }

    // Independently replay one revision at a time, losing the first
    // completion reply before acknowledging it.
    let mut seals = Vec::new();
    let mut missed = None;
    let mut records = Vec::new();
    while local.cursor().scanned() < latest.cursor().scanned() {
        let previous = local.cursor();
        let durable = slow
            .next_batch(scope, Duration::ZERO)
            .expect("poll")
            .expect("backlog");
        let [row] = durable.changes() else {
            panic!("one revision");
        };
        assert_eq!(row.task, task);
        assert_eq!(row.sequence.get(), previous.scanned() + 1);
        let revision = local
            .rows()
            .first()
            .map_or(1, |last| last.revision.get() + 1);
        assert_eq!(row.revision.get(), revision);
        if row.completion() == Some(AllVerified) && missed.is_none() {
            // Drop the delivery before saving it. The current picker cannot
            // substitute for a replay of this exact completion record.
            missed = Some(row.clone());
            slow.close();
            assert_eq!(slow.last_applied(), previous);
            slow = watch
                .subscribe(scope, previous, NonZeroU16::MIN)
                .expect("resume");
            continue;
        }
        if let Some(first) = &missed
            && row.sequence == first.sequence
        {
            assert_eq!(row, first);
        }
        seals.push(row.completion());
        records.push(row.clone());
        local.apply(durable).expect("advance one revision");
        assert_eq!(slow.last_applied(), previous);
        slow.acknowledge(scope, local.cursor()).expect("saved");
    }
    seals.dedup();
    assert_eq!(seals, [None, Some(Incomplete), Some(AllVerified)]);
    assert_eq!(delivered, records);
    assert_eq!(local, latest);
    assert_eq!(slow.last_applied(), latest.cursor());
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}

#[test]
fn live_statuses_leave_history_unchanged_and_cannot_escape_revocation_or_close() {
    let (_sessions, _temp, host, app) = profile();
    let task = sealed(&app);
    let filter = Filter::Task(task);
    let original = snapshot(&app, filter);
    let cursor = original.cursor();
    let watch = Watch::new(&*app.shared.store);
    let mut replay = watch
        .subscribe(app.scope(), cursor, NonZeroU16::MIN)
        .expect("replay");
    let subscribe = || app.subscribe(filter).expect("stream");
    let visible = subscribe();
    let revoked = subscribe();
    let delayed = subscribe();
    let rows = full(&visible);
    let [update] = rows.as_slice() else {
        panic!("one visible status");
    };
    assert_eq!(update.record.task, task);
    assert_picker(update, &original.rows()[0]);
    assert!(
        replay
            .next_batch(app.scope(), Duration::ZERO)
            .expect("no event")
            .is_none()
    );
    assert_eq!(replay.last_applied(), cursor);
    assert_eq!(snapshot(&app, filter), original);

    let principal = PrincipalId::new(1).expect("principal");
    host.revoke(principal).expect("revoke");
    let denied = ProfileError::Storage(StoreFailure::Unauthorized);
    for stream in [visible, revoked] {
        assert_eq!(stream.next(Duration::ZERO).err(), Some(denied.clone()));
    }
    assert_eq!(
        replay.next_batch(app.scope(), Duration::ZERO).err(),
        Some(crate::ServiceError::Storage(StoreFailure::Unauthorized))
    );
    assert_eq!(replay.last_applied(), cursor);
    let fresh = host.client(principal).expect("new grant");
    assert_eq!(delayed.next(Duration::ZERO).err(), Some(denied.clone()));
    assert_eq!(app.subscribe(filter).err(), Some(denied));
    assert_eq!(
        watch
            .subscribe(fresh.scope(), cursor, NonZeroU16::MIN)
            .err(),
        Some(crate::ServiceError::Storage(StoreFailure::Unauthorized))
    );
    let renewed = snapshot(&fresh, filter);
    assert_eq!(renewed.rows(), original.rows());
    let mut replay = watch
        .subscribe(fresh.scope(), renewed.cursor(), NonZeroU16::MIN)
        .expect("new replay")
        .until_close(&fresh.shared.closing);
    let closing = fresh.subscribe(filter).expect("new stream");
    let rows = full(&closing);
    let [renewed_view] = rows.as_slice() else {
        panic!("one authorized revision");
    };
    assert_picker(renewed_view, &renewed.rows()[0]);
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    assert_eq!(
        closing.next(Duration::MAX).err(),
        Some(ProfileError::Closed)
    );
    assert_eq!(
        replay.next_batch(fresh.scope(), Duration::MAX).err(),
        Some(crate::ServiceError::Storage(StoreFailure::Closed))
    );
    assert_eq!(replay.last_applied(), renewed.cursor());
}
