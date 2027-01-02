//! A persisted completion alone cannot finish a recheck measurement.
//! Time the open separately, with no observer barrier inside either interval.

use super::*;

pub(super) fn checked(
    options: ProfileOptions,
    task: TaskId,
) -> (ManagedProfile, ProfileClient, Duration, Duration) {
    let start = Instant::now();
    let profile = ManagedProfile::open(options).expect("reopen");
    let opened = start.elapsed();
    let owner = client(&profile);
    let previous = owner
        .task_view(task)
        .expect("existing task")
        .record
        .control_version;
    let version = owner.recheck(task).expect("explicit recheck");
    assert_ne!(version, previous);
    loop {
        let view = owner.task_view(task).expect("rechecking without network");
        assert_eq!(view.record.control_version, version);
        if !view.record.recheck_requested
            && view.record.completion().is_some_and(|c| c.all_verified())
        {
            break;
        }
        retry(start + WAIT);
    }
    let elapsed = start.elapsed();
    (profile, owner, opened, elapsed)
}
