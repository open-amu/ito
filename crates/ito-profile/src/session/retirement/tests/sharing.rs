//! Changing the upload policy cannot stand in for a disk retry. Only an
//! explicit resume lets the failed writer give its pins to a successor.

use super::*;
use ito_domain::{SharingGoal, SharingPolicy};

#[test]
fn a_policy_change_alone_keeps_the_space_blocker_on_the_same_writer() {
    let (_sessions, _temp, host, app) = profile();
    let id = add(&app, 2).task;
    let original = running(&app, id);
    let files = claim(&app, id);
    *app.shared.output_full.lock().expect("output fault") = Some(id);
    let full =
        || app.task_view(id).map(crate::status::obstacle) == Ok(Some(crate::status::DiskFull));
    eventually(full);
    let mut version = original.control_version();
    for policy in [
        SharingPolicy::DuringDownload(SharingGoal::CONTINUOUS),
        SharingPolicy::Disabled,
    ] {
        let previous = version;
        version = app
            .configure_task(id, crate::TaskEdit::Sharing(policy.clone()), Some(previous))
            .expect("edit");
        assert_ne!(version, previous);
        assert_eq!(
            app.configure_task(id, crate::TaskEdit::Sharing(policy), Some(version)),
            Ok(version)
        );
        eventually(|| {
            let task = app.task(id).expect("held");
            assert_eq!(task.execution(), original.execution());
            assert_eq!(task.writers(), original.writers());
            assert_eq!(task.control_version(), version);
            full()
        });
        assert!(claim(&app, id) == files);
    }
    assert_eq!(app.resume(id, Some(version)), Ok(version));
    eventually(|| app.task(id).expect("retiring").execution() != original.execution());
    let next = running(&app, id);
    assert_eq!(
        next.execution().generation.get(),
        original.execution().generation.get() + 1
    );
    assert_eq!(next.control_version(), version);
    assert!(claim(&app, id) == files);
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}
