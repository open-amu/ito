//! The original receipt remains authoritative after an unknown result,
//! including when a later command has already changed the target.

use super::*;
use crate::fixture;

#[test]
fn a_lost_answer_can_only_replay_before_revocation_under_the_original_command() {
    let (_temp, app, row) = fixture::unscheduled();
    let expected = row.control_version;
    let task = row.task;
    let mut edit = Submission::default();
    let command = |request| {
        Command::Pause(Pause {
            request,
            task,
            expected,
        })
    };
    let request = edit.request(&app, command).expect("issued");
    let unknown = || {
        app.accepted(
            request.clone(),
            None,
            Err(StoreFailure::OutcomeUnknown.into()),
        )
    };
    assert_eq!(unknown(), Err(StoreFailure::OutcomeUnknown.into()));
    assert_eq!(edit.request(&app, command), Ok(request.clone()));
    let paused = app.shared.service.submit(request.clone()).expect("pause");
    let resumed = app
        .resume(task, Some(paused.control_version))
        .expect("later intent");
    let before = app.task(task).expect("after resume");
    assert_eq!(unknown(), Ok(paused.control_version));
    assert_eq!(app.shared.service.submit(request.clone()), Ok(paused));
    assert_eq!(app.task(task), Ok(before.clone()));
    assert_eq!(before.control_version(), resumed);
    assert_eq!(before.desired(), Desired::Run);
    app.shared
        .store
        .authorize(app.scope.principal)
        .expect("replace grant");
    assert_eq!(unknown(), Err(StoreFailure::OutcomeUnknown.into()));
    assert_eq!(
        app.resume(task, None),
        Err(StoreFailure::Unauthorized.into())
    );
    app.shared.stop();
    app.shared.announcers.join().expect("join");
}

#[test]
fn windows_do_not_alias_another_history_or_truncate_large_identifiers() {
    let (_temp, app, row) = fixture::unscheduled();
    let window = fixture::window(&app);
    let mut wrong = window;
    wrong.history.epoch = crate::StoreEpoch::new(wrong.history.epoch.get() + 1).expect("epoch");
    let request = wrong.request_id().expect("other key");
    assert_ne!(window.request_id(), Ok(request));
    let command = Command::Pause(Pause {
        request,
        task: row.task,
        expected: row.control_version,
    });
    assert_eq!(
        app.shared.service.submit(Request {
            scope: app.scope,
            window: wrong,
            command
        }),
        Err(ServiceError::Storage(StoreFailure::WrongEpoch))
    );
    assert_eq!(fixture::receipt(&app, window), None);
    let mut high = window;
    high.history.epoch = crate::StoreEpoch::new(1_u64 << 31).expect("epoch");
    assert_eq!(high.request_id(), Err(StoreFailure::OutOfRange));
    high = window;
    high.serial = std::num::NonZeroU64::new(1_u64 << 32).expect("serial");
    assert_eq!(high.request_id(), Err(StoreFailure::OutOfRange));
    app.shared.stop();
    app.shared.announcers.join().expect("join");
}

#[test]
fn reconciling_a_lost_choice_requires_the_original_members_and_authorization() {
    let (_temp, app, _) = fixture::unscheduled();
    let row = fixture::unselected(&app, fixture::TORRENT);
    let task = row.task;
    let expected = app.pause(task, None).expect("paused");
    let first = FileId::new(1).expect("empty");
    let second = FileId::new(2).expect("byte");
    let window = fixture::next_window(&app);
    let selected = app
        .select(task, Some(expected), &[second, first])
        .expect("select");
    let request = Request {
        scope: app.scope,
        window,
        command: Command::Select(ito_ports::acceptance::Select {
            request: window.request_id().expect("request"),
            task,
            expected,
        }),
    };
    let unknown = |members: Option<&[FileId]>| {
        app.accepted(
            request.clone(),
            members,
            Err(StoreFailure::OutcomeUnknown.into()),
        )
    };
    assert_eq!(unknown(Some(&[first, second])), Ok(selected));
    assert_eq!(
        unknown(Some(&[first])),
        Err(StoreFailure::OutcomeUnknown.into())
    );
    assert_eq!(unknown(None), Err(StoreFailure::OutcomeUnknown.into()));
    assert_eq!(app.select(task, None, &[first, second]), Ok(selected));
    let after = app.task(task).expect("paused selection");
    assert_eq!(after.control_version(), selected);
    app.shared
        .store
        .authorize(app.scope.principal)
        .expect("revoke");
    assert_eq!(
        unknown(Some(&[first, second])),
        Err(StoreFailure::OutcomeUnknown.into())
    );
    assert_eq!(
        app.select(task, None, &[first, second]),
        Err(StoreFailure::Unauthorized.into())
    );
    app.shared.stop();
    app.shared.announcers.join().expect("join");
}
