//! No suppressed command consumes a version or activates an old grant.
//! A receipt belongs to the original complete policy, even on reconciliation.

use super::*;
use crate::StoreFailure;
use crate::{AddOptions, ErrorAction, SharingGoal, Torrent, fixture};
use ito_ports::acceptance::{Command, ConfigureTask, Request};

#[test]
fn unsupported_phases_are_refused_even_when_admission_is_paused() {
    let (_temp, app, row) = fixture::unscheduled();
    let torrent = Torrent::parse(fixture::TORRENT).expect("torrent");
    let key = fixture::host_id();
    let before = app.task(row.task).expect("current");
    let next = fixture::next_window(&app);
    for policy in [
        SharingPolicy::Seed(SharingGoal::CONTINUOUS),
        SharingPolicy::Always(SharingGoal::MANUAL_STOP),
    ] {
        assert_eq!(
            app.add(
                key,
                &torrent,
                AddOptions::default().paused().sharing(policy.clone())
            ),
            Err(ProfileError::UnsupportedSharing)
        );
        assert_eq!(
            app.configure_task(row.task, crate::TaskEdit::Sharing(policy), None),
            Err(ProfileError::UnsupportedSharing)
        );
    }
    assert_eq!(fixture::window(&app), next);
    assert_eq!(app.task(row.task), Ok(before));
    assert_eq!(
        ProfileError::UnsupportedSharing.action(),
        ErrorAction::CorrectInput
    );
    let task = app
        .add(key, &torrent, AddOptions::default().paused())
        .expect("unused key")
        .task;
    let view = app.task_view(task).expect("off");
    assert_eq!(view.status.sharing.policy(), SharingPolicy::Disabled);
    assert_eq!(
        app.configure_task(
            task,
            crate::TaskEdit::Sharing(SharingPolicy::Disabled),
            None
        ),
        Ok(view.record.control_version)
    );
    assert_eq!(app.task_view(task), Ok(view));
    app.shared.stop();
    assert_eq!(
        app.configure_task(
            task,
            crate::TaskEdit::Sharing(SharingPolicy::Seed(SharingGoal::CONTINUOUS)),
            None
        ),
        Err(ProfileError::Closed)
    );
    app.shared.announcers.join().expect("join");
}

#[test]
fn a_lost_policy_reply_cannot_be_recovered_with_another_threshold_or_grant() {
    let (_temp, app, row) = fixture::unscheduled();
    let task = row.task;
    let window = fixture::next_window(&app);
    let expected = row.control_version;
    let permit = SharingPolicy::DuringDownload(SharingGoal::CONTINUOUS);
    let request = |value: &SharingPolicy| Request {
        scope: app.scope,
        window,
        command: Command::ConfigureTask(ConfigureTask {
            request: window.request_id().expect("key"),
            task,
            expected,
            setting: ito_ports::acceptance::TaskSetting::Sharing(SharingIntent::new(value)),
        }),
    };
    let unknown = |value| {
        app.accepted(
            request(value),
            None,
            Err(StoreFailure::OutcomeUnknown.into()),
        )
    };
    let unresolved = Err(StoreFailure::OutcomeUnknown.into());
    assert_eq!(unknown(&permit), unresolved);
    let changed = app
        .configure_task(
            task,
            crate::TaskEdit::Sharing(permit.clone()),
            Some(expected),
        )
        .expect("edit");
    let stopped = app
        .configure_task(
            task,
            crate::TaskEdit::Sharing(SharingPolicy::Disabled),
            Some(changed),
        )
        .expect("stop");
    let latest = app.task(task).expect("disabled");
    assert_eq!(unknown(&permit), Ok(changed));
    assert_eq!(
        unknown(&SharingPolicy::DuringDownload(SharingGoal::MANUAL_STOP)),
        unresolved
    );
    assert_eq!(app.task(task), Ok(latest));
    app.shared
        .store
        .authorize(app.scope.principal)
        .expect("renew");
    assert_eq!(unknown(&permit), unresolved);
    assert_eq!(
        app.configure_task(
            task,
            crate::TaskEdit::Sharing(SharingPolicy::Disabled),
            Some(stopped)
        ),
        Err(StoreFailure::Unauthorized.into())
    );
    app.shared.stop();
    app.shared.announcers.join().expect("join");
}
