//! Observe the offline baseline before allowing the seed to respond.
//! Neither reading the prefix nor rechecking it can count as network traffic.

use super::{AddReceipt, PARTIAL, ProfileClient, poll};
use ito_profile::{Filter, ListUpdate, Subscription, TaskView};
use std::time::Duration;

pub(super) fn baseline(client: &ProfileClient, intent: AddReceipt) -> Subscription {
    let updates = client
        .subscribe(Filter::Task(intent.task))
        .expect("subscribe");
    let Some(ListUpdate::Full(rows)) = updates.next(Duration::from_millis(250)).expect("baseline")
    else {
        panic!("missing offline baseline");
    };
    let [initial] = rows.as_slice() else {
        panic!("expected one task");
    };
    check(initial, intent);
    let status = if initial.status.traffic.is_some() {
        initial.status
    } else {
        poll("offline traffic baseline", || {
            read(&updates, intent)?
                .into_iter()
                .map(|row| row.status)
                .find(|status| status.traffic.is_some())
        })
    };
    let progress = status.verified.expect("prefix");
    assert_eq!(progress.bytes, PARTIAL as u64);
    assert!(progress.wanted > progress.bytes);
    assert_eq!(
        status.traffic.expect("baseline").download_bytes_per_second,
        0
    );
    updates
}

pub(super) fn downloaded(updates: Subscription, intent: AddReceipt, total: usize) {
    let mut observed_rate = false;
    poll("a live download rate and all verified bytes", || {
        let mut finished = false;
        for row in read(&updates, intent)? {
            if let Some(progress) = row.status.verified {
                assert_eq!(progress.wanted, total as u64);
                if let Some(traffic) = row.status.traffic {
                    observed_rate |= traffic.download_bytes_per_second > 0;
                    finished |= observed_rate && progress.bytes == progress.wanted;
                }
            }
        }
        finished.then_some(())
    });
}

fn read(updates: &Subscription, intent: AddReceipt) -> Option<Vec<TaskView>> {
    let ListUpdate::Changed(rows) = updates.next(Duration::from_millis(250)).expect("poll")? else {
        panic!("unexpected replacement during transfer");
    };
    assert!(!rows.is_empty());
    for row in &rows {
        check(row, intent);
    }
    Some(rows)
}

fn check(row: &TaskView, intent: AddReceipt) {
    assert_eq!(row.record.task, intent.task);
    assert_eq!(row.record.control_version, intent.control_version);
    assert!(row.record.revision.get() >= intent.revision.get());
}
