//! Exercise each dimension independently, including tight host budgets.
//! Reject a request that can never fit before it acquires a driver turn.

use super::*;
use crate::scheduler::{Capacity, Limits, Scheduler};

#[test]
fn each_picker_pays_for_its_own_flags_up_to_the_persistent_limit() {
    for count in [1, 7, 8, 9, 4096, MAX_PIECES] {
        assert_eq!(picker_bytes(count as u64), Ok(count * 3));
    }
    for invalid in [0, MAX_PIECES as u64 + 1, u64::MAX] {
        assert_eq!(picker_bytes(invalid), Err(StoreFailure::OutOfRange));
    }
}

#[test]
fn both_file_limits_and_the_largest_picker_fit_together_at_desktop_defaults() {
    let size = GroupSize {
        target_count: MAX_TARGETS,
        slot_count: MAX_SLOTS,
    };
    let scheduler = Scheduler::default();
    let mut permit = scheduler.ordinary(size_of::<Task>()).expect("message");
    permit
        .charge(layout_bytes(size).expect("layout"))
        .expect("group fits");
    permit
        .charge(picker_bytes(MAX_PIECES as u64).expect("picker"))
        .expect("all fit");
    for invalid in [
        GroupSize {
            target_count: MAX_TARGETS + 1,
            ..size
        },
        GroupSize {
            slot_count: MAX_SLOTS + 1,
            ..size
        },
        GroupSize {
            target_count: 0,
            ..size
        },
        GroupSize {
            slot_count: 0,
            ..size
        },
    ] {
        assert_eq!(layout_bytes(invalid), Err(StoreFailure::OutOfRange));
    }
    drop(permit);
    assert_eq!(scheduler.usage(), Ok(Capacity::default()));
}

#[test]
fn one_more_piece_is_permanently_too_large_but_a_second_caller_can_wait() {
    let group = layout_bytes(GroupSize {
        target_count: 1,
        slot_count: 1,
    })
    .expect("layout");
    let limit = group + picker_bytes(4096).expect("picker");
    let reserve = Capacity {
        messages: 1,
        bytes: 8192,
    };
    let total = Capacity {
        messages: 4,
        bytes: limit + reserve.bytes,
    };
    let scheduler = Scheduler::new(Limits::new(total, reserve, 2).expect("limits"));
    let mut permit = scheduler.ordinary(group).expect("files");
    assert_eq!(
        permit.charge(picker_bytes(4097).expect("flags")),
        Err(StoreFailure::OutOfRange)
    );
    assert_eq!(permit.charge(picker_bytes(4096).expect("flags")), Ok(()));
    assert_eq!(scheduler.usage().expect("full").bytes, limit);
    assert!(matches!(scheduler.ordinary(1), Err(StoreFailure::Busy)));
    drop(permit);
    assert_eq!(scheduler.usage(), Ok(Capacity::default()));
}

#[test]
fn each_selected_slot_pays_for_its_file_sample_as_well_as_the_physical_groups() {
    let cost = |slot_count| {
        layout_bytes(GroupSize {
            target_count: 1,
            slot_count,
        })
        .expect("layout")
    };
    let physical =
        2 * (size_of::<Payload>() + 2 * PAYLOAD_PATH_BYTES + ito_ports::files::MAX_PATH_BYTES);
    let sample = 2 * size_of::<ito_domain::FileProgress>();
    assert_eq!(
        cost(MAX_TARGETS) - cost(1),
        (MAX_TARGETS - 1) * (physical + sample + LAYOUT_SLOT_BYTES)
    );
    assert_eq!(
        cost(MAX_SLOTS) - cost(MAX_TARGETS),
        (MAX_SLOTS - MAX_TARGETS) * LAYOUT_SLOT_BYTES
    );
}
