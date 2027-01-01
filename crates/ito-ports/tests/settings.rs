//! A queue edit names its exact anchor without acquiring another task's
//! authority. The transaction still checks both owners and current places.

use ito_domain::{DomainError, SharingGoal, SharingPolicy, TaskId, TaskLimits};
use ito_ports::{
    acceptance::{QueueMove, TaskSetting},
    sharing::SharingIntent,
};

#[test]
fn moving_before_oneself_is_never_an_accepted_change() {
    let task = TaskId::new(1).expect("owner");
    let other = TaskId::new(2).expect("anchor");
    for position in [QueueMove::Front, QueueMove::Back, QueueMove::Before(other)] {
        let setting = TaskSetting::Queue(position);
        assert_eq!(setting.check(task), Ok(()));
    }
    assert_eq!(
        TaskSetting::Queue(QueueMove::Before(task)).check(task),
        Err(DomainError::TaskMismatch)
    );
}

#[test]
fn independent_caps_cannot_confer_an_upload_policy() {
    let task = TaskId::new(1).expect("owner");
    for caps in [
        TaskLimits::default(),
        TaskLimits::new(None, Some(1024), Some(100)).expect("rates"),
    ] {
        assert_eq!(TaskSetting::Limits(caps).check(task), Ok(()));
    }
    let seed = SharingIntent::new(&SharingPolicy::Seed(SharingGoal::CONTINUOUS));
    assert_eq!(
        TaskSetting::Sharing(seed).check(task),
        Err(DomainError::InvalidSharingGoal)
    );
}
