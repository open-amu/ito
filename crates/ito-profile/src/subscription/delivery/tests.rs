//! Transient delivery bounds hold independently of polling speed and store traffic.

use super::*;
use crate::{
    Activity, Task, TaskBlocker, TaskId,
    coordinator::{Parked, Report},
};
use ito_domain::{Download, ExecutionId, InstanceEpoch, InstanceId, OutputId, Session, SourceId};

fn ready(number: u64) -> Task {
    Task::new(
        TaskId::new(number).expect("task"),
        ExecutionId::new(number).expect("execution"),
        Session {
            instance: InstanceId::new(1).expect("instance"),
            epoch: InstanceEpoch::new(1).expect("first"),
        },
        Download {
            source: SourceId::new(number).expect("source"),
            output: OutputId::new(number).expect("output"),
        },
    )
}

#[test]
fn each_subscriber_gets_up_to_64_latest_values_once_per_quarter_second() {
    let start = Instant::now();
    let mut recent = Recent::default();
    let mut first = Delivery::default();
    let mut second = Delivery::default();
    for number in 1..=65 {
        recent.publish(&ready(number), Report::Waiting(Parked::Capacity), start);
    }
    let changed = ready(2);
    recent.publish(&changed, Report::Waiting(Parked::Files), start);
    let updates = first.take(&recent, start);
    assert_eq!(updates.len(), 64);
    assert_eq!(updates[0].key.task.get(), 3);
    let newest = updates[63].at(start);
    assert_eq!(newest.task.get(), 2);
    assert_eq!(
        newest.status.activity,
        Activity::Blocked(TaskBlocker::Files)
    );
    first.delivered(start);
    recent.publish(&changed, Report::Waiting(Parked::Capacity), start);
    let before = start + Duration::from_millis(249);
    assert!(first.take(&recent, before).is_empty());
    assert_eq!(
        first.wait(Duration::MAX, true, &recent, before),
        Duration::from_millis(1)
    );
    assert_eq!(second.take(&recent, before).len(), 64);
    let due = start + Duration::from_millis(250);
    let next = first.take(&recent, due);
    assert_eq!(next.len(), 1);
    assert_eq!(next[0].key.task.get(), 2);
    assert!(first.take(&recent, due).is_empty());
    assert!(second.take(&recent, due).is_empty());
}

#[test]
fn an_idle_profile_needs_no_extra_wakeup_after_delivery() {
    let now = Instant::now();
    let mut recent = Recent::default();
    let mut delivery = Delivery::default();
    let full = Duration::from_secs(1);
    assert_eq!(delivery.wait(full, false, &recent, now), full);
    assert_eq!(
        delivery.wait(full, true, &recent, now),
        Duration::from_millis(250)
    );
    assert_eq!(
        delivery.wait(Duration::ZERO, true, &recent, now),
        Duration::ZERO
    );
    recent.publish(&ready(1), Report::Waiting(Parked::Files), now);
    assert_eq!(delivery.wait(full, false, &recent, now), Duration::ZERO);
    assert_eq!(delivery.take(&recent, now).len(), 1);
    delivery.delivered(now);
    assert_eq!(delivery.wait(full, false, &recent, now), full);
}
