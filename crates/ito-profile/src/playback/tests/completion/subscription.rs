//! A reader can miss every intermediate progress update. Its saved view
//! still sees each seal, and a new grant must start from a new snapshot.

use super::*;
use crate::{Activity, Filter, VerifiedBytes};
use std::num::NonZeroU16;

const FULL: VerifiedBytes = VerifiedBytes {
    bytes: PIECE as u64,
    wanted: PIECE as u64,
};

fn sealed(app: &ProfileClient) -> TaskId {
    let task = complete(app);
    // The native seal and publication of its picker observation are
    // independent. Keep the subscriber idle until both are visible.
    eventually(|| {
        let current = app.task_view(task).expect("visible task");
        current.status.activity == Activity::Idle && current.status.verified == Some(FULL)
    });
    task
}

#[test]
fn a_slow_subscriber_gets_current_progress_but_replays_each_seal_in_order() {
    let (_sessions, _temp, mut host, app) = profile();
    let mut local = app.snapshot(Filter::All).expect("empty view");
    let start = local.cursor();
    let mut slow = app.subscribe(start, NonZeroU16::MIN).expect("subscribe");
    let task = sealed(&app);
    let latest = app.snapshot(Filter::All).expect("sealed view");
    let [current] = latest.rows() else {
        panic!("one completed task");
    };
    assert_eq!(current.task, task);
    assert_eq!(current.completion(), Some(AllVerified));
    assert_eq!(slow.last_applied(), start);

    let mut seals = Vec::new();
    let mut missed = None;
    while local.cursor().scanned() < latest.cursor().scanned() {
        let previous = local.cursor();
        let batch = slow
            .next_batch(Duration::ZERO)
            .expect("poll")
            .expect("backlog");
        if previous == start {
            let [update] = batch.statuses.as_slice() else {
                panic!("one live picker");
            };
            assert_eq!(update.task, task);
            assert_eq!(update.control_version, current.control_version);
            assert_eq!(update.status.activity, Activity::Idle);
            assert_eq!(update.status.verified, Some(FULL));
            let traffic = update.status.traffic.expect("offline counters");
            assert_eq!((traffic.downloaded_bytes, traffic.uploaded_bytes), (0, 0));
            assert_eq!(
                (
                    traffic.download_bytes_per_second,
                    traffic.upload_bytes_per_second
                ),
                (0, 0)
            );
        }
        let durable = batch.durable.expect("one durable change");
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
            slow = app.subscribe(previous, NonZeroU16::MIN).expect("resume");
            continue;
        }
        if let Some(first) = &missed
            && row.sequence == first.sequence
        {
            assert_eq!(row, first);
        }
        seals.push(row.completion());
        local.apply(durable).expect("advance one revision");
        assert_eq!(slow.last_applied(), previous);
        slow.acknowledge(local.cursor()).expect("saved");
    }
    seals.dedup();
    assert_eq!(seals, [None, Some(Incomplete), Some(AllVerified)]);
    assert_eq!(local, latest);
    assert_eq!(slow.last_applied(), latest.cursor());
    assert_eq!(host.close(TIMEOUT), Ok(ShutdownState::Clean));
}

#[test]
fn live_statuses_carry_no_cursor_and_cannot_escape_revocation_or_close() {
    let (_sessions, _temp, mut host, app) = profile();
    let task = sealed(&app);
    let snapshot = app.snapshot(Filter::Task(task)).expect("current");
    let cursor = snapshot.cursor();
    let subscribe = || app.subscribe(cursor, NonZeroU16::MIN).expect("stream");
    let mut visible = subscribe();
    let revoked = subscribe();
    let batch = visible
        .next_batch(Duration::ZERO)
        .expect("poll")
        .expect("live");
    assert!(batch.durable.is_none());
    let [update] = batch.statuses.as_slice() else {
        panic!("one visible status");
    };
    assert_eq!(update.task, task);
    assert_eq!(update.control_version, snapshot.rows()[0].control_version);
    assert_eq!(update.status.verified, Some(FULL));
    assert_eq!(visible.last_applied(), cursor);
    assert_eq!(
        app.snapshot(Filter::Task(task)).expect("unchanged"),
        snapshot
    );

    let principal = PrincipalId::new(1).expect("principal");
    host.revoke(principal).expect("revoke");
    let denied = ProfileError::Storage(StoreFailure::Unauthorized);
    for mut stream in [visible, revoked] {
        assert_eq!(
            stream.next_batch(Duration::ZERO).err(),
            Some(denied.clone())
        );
        assert_eq!(stream.last_applied(), cursor);
    }
    let fresh = host.client(principal).expect("new grant");
    assert_eq!(fresh.subscribe(cursor, NonZeroU16::MIN).err(), Some(denied));
    let renewed = fresh.snapshot(Filter::Task(task)).expect("new view");
    assert_eq!(renewed.rows(), snapshot.rows());
    let mut closing = fresh
        .subscribe(renewed.cursor(), NonZeroU16::MIN)
        .expect("new stream");
    assert_eq!(host.close(TIMEOUT), Ok(ShutdownState::Clean));
    assert_eq!(
        closing.next_batch(Duration::MAX).err(),
        Some(ProfileError::Closed)
    );
    assert_eq!(closing.last_applied(), renewed.cursor());
}
