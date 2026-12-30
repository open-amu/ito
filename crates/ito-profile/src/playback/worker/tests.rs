//! A periodic task review controls idle cleanup. Only the runtime's own
//! grant checks authorize a seek or delivery.

use super::*;

#[test]
fn review_defers_on_busy_but_a_changed_intent_or_lost_authorization_closes_the_group() {
    let (_, task, _) = crate::fixture::confirmed(1);
    let expected = task.control_version();
    let paused = task.pause(task.execution().task, expected).expect("pause");
    assert_eq!(current(Ok(task), expected), Ok(true));
    assert_eq!(current(Ok(paused), expected), Ok(false));
    for error in [
        ProfileError::Closed,
        ProfileError::Missing,
        StoreFailure::Unauthorized.into(),
    ] {
        assert_eq!(current(Err(error), expected), Ok(false));
    }
    let corrupt = ProfileError::Storage(StoreFailure::Corrupt);
    assert_eq!(current(Err(corrupt.clone()), expected), Err(corrupt));
    assert_eq!(current(Err(StoreFailure::Busy.into()), expected), Ok(true));
}

#[test]
fn revoked_direct_authority_cannot_be_reported_as_a_missing_file() {
    use crate::{
        FileId, PrincipalId, ShutdownState,
        fixture::{add, eventually, profile},
    };
    let (_sessions, _temp, host, app) = profile();
    let task = add(&app, 1).task;
    eventually(|| {
        app.task(task)
            .expect("complete")
            .completion()
            .is_some_and(ito_domain::Completion::wanted_complete)
    });
    let live = app.task(task).expect("live");
    app.pause(app.request().expect("pause"), task, live.control_version())
        .expect("pause");
    let file = FileId::new(1).expect("file");
    let reader = app
        .open_reader(task, file, Duration::from_secs(10))
        .expect("direct");
    let before = app.task(task).expect("confirmed");
    let wake = PlaybackWake::default();
    let review = direct::Review::new(&app.shared, reader.group(), &wake);
    let renewed = host
        .client(PrincipalId::new(1).expect("same principal"))
        .expect("new grant");
    review.failed(file, StoreFailure::Unauthorized);
    assert_eq!(renewed.task(task), Ok(before));
    assert_eq!(
        renewed.task_view(task).map(crate::status::obstacle),
        Ok(None)
    );
    assert_eq!(
        host.shutdown(Duration::from_secs(10)),
        Ok(ShutdownState::Clean)
    );
}
