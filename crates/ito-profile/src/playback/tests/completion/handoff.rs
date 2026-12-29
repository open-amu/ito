//! Closing a newly admitted writer must not confuse an inherited pending
//! choice with a new selection. No reads or priority grants have run yet.

use super::*;

#[test]
fn closing_during_dispatch_keeps_completion_with_or_without_a_new_pause() {
    for pause in [false, true] {
        let (_sessions, temp, mut host, app) = profile();
        let task = complete(&app);
        assert_eq!(host.close(TIMEOUT), Ok(ShutdownState::Clean));
        let (mut host, app) = reopen(&temp);
        let before = app.task(task).expect("queued");
        assert_eq!(before.completion(), Some(AllVerified));
        let (started, held) = sync_channel(0);
        let (release, gate) = sync_channel(0);
        *app.shared.before_create.lock().expect("gate") = Some(Box::new(move || {
            started.send(()).expect("dispatch");
            gate.recv_timeout(TIMEOUT).expect("close in progress");
        }));
        request_reader(&app, task, FileId::new(1).expect("file"));
        held.recv_timeout(TIMEOUT).expect("dispatched");
        let pending = app.task(task).expect("unconfirmed");
        assert!(matches!(pending.creation(), Creation::Dispatching(_)));
        assert_eq!(pending.confirmed_selection(), None);
        assert_eq!(pending.completion(), Some(AllVerified));
        let intent = if pause {
            app.pause(app.request().expect("key"), task, pending.control_version())
                .expect("pause")
                .control_version
        } else {
            pending.control_version()
        };
        assert_eq!(host.close(Duration::ZERO), Ok(ShutdownState::TimedOut));
        release.send(()).expect("release");
        assert_eq!(host.close(TIMEOUT), Ok(ShutdownState::Clean));
        let (mut host, app) = reopen(&temp);
        let current = app.task(task).expect("handoff");
        assert_eq!(current.creation(), Creation::Ready);
        assert_eq!(current.control_version(), intent);
        assert_eq!(
            current.desired(),
            if pause { Desired::Paused } else { Desired::Run }
        );
        assert_eq!(current.confirmed_selection(), None);
        assert_eq!(current.completion(), Some(AllVerified));
        assert_eq!(
            current.execution().generation.get(),
            before.execution().generation.get() + 1
        );
        let view = app.task_view(task).expect("parked");
        assert_eq!(view.record.completion(), Some(AllVerified));
        assert_eq!(view.status.activity, crate::Activity::Idle);
        assert_eq!(host.close(TIMEOUT), Ok(ShutdownState::Clean));
    }
}
