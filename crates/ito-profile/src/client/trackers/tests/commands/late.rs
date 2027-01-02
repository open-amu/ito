//! Pause the provider within a real edit. No caller or control version
//! can authorize a submission that was computed under another grant.

use super::*;

#[test]
fn a_late_key_cannot_publish_after_reauthorization_a_version_change_or_close() {
    let keys = Arc::new(Keys::default());
    let (_sessions, temp, host, mut app) = profile_with(|o| o.keys(keys.clone()));
    let task = create(&app, false, true);
    let id = task.execution().task;
    let sealed = batch(&app, id);
    let blocked = |client: &ProfileClient, version| {
        let (send, requests) = mpsc::channel();
        *keys.gate.lock().expect("gate") = Some(send);
        let worker = client.clone();
        let join =
            std::thread::spawn(move || worker.configure_task(id, replace(OTHER), Some(version)));
        let reply = requests.recv_timeout(LIMIT).expect("provider called");
        (join, reply)
    };
    let version = task.control_version();
    let (join, reply) = blocked(&app, version);
    app = host.client(app.scope().principal).expect("new grant");
    reply.send(true).expect("late key");
    assert_eq!(
        join.join().expect("edit"),
        Err(StoreFailure::Unauthorized.into())
    );
    assert_eq!(app.task(id), Ok(task));
    assert_eq!(batch(&app, id), sealed);

    let (join, reply) = blocked(&app, version);
    let running = app.resume(id, Some(version)).expect("change intent");
    let paused = app
        .pause(id, Some(running))
        .expect("same intent, newer version");
    reply.send(true).expect("late key");
    assert_eq!(join.join().expect("edit"), Err(conflict(version, paused)));
    assert_eq!(batch(&app, id), sealed);
    check(&app, id, paused, &["first.invalid"]);

    let (join, reply) = blocked(&app, paused);
    assert_eq!(host.shutdown(Duration::ZERO), Ok(ShutdownState::TimedOut));
    reply.send(true).expect("late key");
    assert_eq!(join.join().expect("edit"), Err(ProfileError::Closed));
    assert_eq!(host.shutdown(LIMIT), Ok(ShutdownState::Clean));
    assert_eq!(
        app.configure_task(id, add(OTHER), None),
        Err(ProfileError::Closed)
    );
    let (host, app) = reopen(&temp, &app, keys);
    assert_eq!(app.task(id).expect("reopen").control_version(), paused);
    assert_eq!(batch(&app, id), sealed);
    check(&app, id, paused, &["first.invalid"]);
    assert_eq!(host.shutdown(LIMIT), Ok(ShutdownState::Clean));
}
