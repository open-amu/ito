//! The store queue must never retain driver capacity beyond its reservation.

use super::{Child, fit_children};
use ito_domain::BindingId;
use std::num::NonZeroU64;

#[test]
fn fitting_a_stop_discards_only_unused_capacity_and_never_truncates_a_child() {
    let child = Child {
        lifetime: BindingId::new(1).expect("lifetime"),
        native: NonZeroU64::MIN,
        stopped: true,
        closed: false,
        detached: false,
    };
    let mut children = Vec::with_capacity(1024);
    children.push(child);
    assert!(fit_children(&mut children, 1));
    assert_eq!(children.capacity(), 1);
    assert_eq!(children, [child]);

    let other = Child {
        lifetime: BindingId::new(2).expect("second"),
        ..child
    };
    children.push(other);
    assert!(!fit_children(&mut children, 1));
    assert_eq!(children, [child, other]);
}
