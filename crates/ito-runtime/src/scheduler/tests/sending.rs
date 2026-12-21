//! Exclusive senders do not consume an additional queue entry or
//! serialize independent bindings of the same backend session.

use super::*;

#[test]
fn a_binding_turn_excludes_exactly_one_lifetime_and_releases_before_its_permit() {
    use ito_domain::{Attempt, Binding, BindingId, CreateAttempt};
    let scheduler = budget(4096);
    let task_id = TaskId::new(1).expect("task");
    let instance = InstanceId::new(2).expect("instance");
    let SelectionAdmission::Fresh { task, .. } = fresh(task_id, instance) else {
        panic!("fresh")
    };
    let first = Binding {
        attempt: CreateAttempt {
            execution: task.execution(),
            number: Attempt::new(1).expect("attempt"),
        },
        id: BindingId::new(10).expect("first"),
    };
    let second = Binding {
        id: BindingId::new(11).expect("second"),
        ..first
    };
    let mut ordinary = scheduler.ordinary(1).expect("ordinary");
    let mut urgent = scheduler.urgent(1).expect("urgent");
    let active = ordinary.binding_turn(first).expect("enable");
    assert_eq!(urgent.binding_turn(first).err(), Some(StoreFailure::Busy));
    let independent = urgent.binding_turn(second).expect("unrelated stop");
    assert_eq!(
        scheduler.usage(),
        Ok(Capacity {
            messages: 2,
            bytes: 2
        })
    );
    drop(independent);
    drop(active);
    drop(urgent.binding_turn(first).expect("stop"));
    scheduler.seal().expect("shutdown");
    assert_eq!(
        ordinary.binding_turn(first).err(),
        Some(StoreFailure::Closed)
    );
    drop(ordinary);
    drop(urgent);
    assert_eq!(scheduler.usage(), Ok(Capacity::default()));
}
