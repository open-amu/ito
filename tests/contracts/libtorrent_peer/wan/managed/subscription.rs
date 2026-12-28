//! Observe the offline baseline before allowing the seed to respond.
//! Neither reading the prefix nor rechecking it can count as network traffic.

use super::{PARTIAL, ProfileClient, Receipt, poll};
use ito_profile::{Filter, Subscription, TaskStatus};
use std::{num::NonZeroU16, time::Duration};

pub(super) fn baseline(client: &ProfileClient, intent: Receipt) -> Subscription<'_> {
    let view = client
        .snapshot(Filter::Task(intent.task))
        .expect("baseline");
    let mut updates = client
        .subscribe(view.cursor(), NonZeroU16::MAX)
        .expect("subscribe");
    let status = poll("offline traffic baseline", || {
        read(&mut updates, intent).filter(|status| status.traffic.is_some())
    });
    let progress = status.verified.expect("prefix");
    assert_eq!(progress.bytes, PARTIAL as u64);
    assert!(progress.wanted > progress.bytes);
    assert_eq!(
        status.traffic.expect("baseline").download_bytes_per_second,
        0
    );
    updates
}

pub(super) fn downloaded(mut updates: Subscription<'_>, intent: Receipt, total: usize) {
    let mut observed_rate = false;
    poll("a live download rate and all verified bytes", || {
        let status = read(&mut updates, intent)?;
        let progress = status.verified?;
        assert_eq!(progress.wanted, total as u64);
        let traffic = status.traffic?;
        observed_rate |= traffic.download_bytes_per_second > 0;
        (observed_rate && progress.bytes == progress.wanted).then_some(())
    });
}

fn read(updates: &mut Subscription<'_>, intent: Receipt) -> Option<TaskStatus> {
    let batch = updates
        .next_batch(Duration::from_millis(250))
        .expect("poll")?;
    let statuses = batch.statuses;
    if let Some(durable) = batch.durable {
        let cursor = durable.cursor();
        updates.acknowledge(cursor).expect("consumed");
    }
    let [update] = statuses.as_slice() else {
        assert!(statuses.is_empty());
        return None;
    };
    assert_eq!(update.task, intent.task);
    assert_eq!(update.control_version, intent.control_version);
    Some(update.status)
}
