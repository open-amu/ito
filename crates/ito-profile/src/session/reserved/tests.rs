//! The control edit wins before the custody transaction. The replacement
//! must keep its registered epoch until it can inspect the new intent.

use super::*;
use ito_domain::InstanceEpoch;
use ito_ports::{
    acceptance::{Command, EngineService, Pause, Request},
    shutdown::ShutdownStore,
};
use std::thread;

#[test]
fn a_busy_edit_keeps_the_successor_registered_until_the_changed_intent_is_visible() {
    let (_temp, client, row) = crate::fixture::unscheduled();
    let shared = &client.shared;
    let task = client.task(row.task).expect("ready");
    let old = task.execution().session;
    let session = Session {
        epoch: InstanceEpoch::new(old.epoch.get() + 1).expect("successor"),
        ..old
    };
    let key = crate::fixture::window(&client);
    let root = shared.output(row.task).expect("root").root;
    let edit = shared.exclusive(row.task).expect("editing");
    let (retained, outcome) = thread::scope(|scope| {
        let worker = scope.spawn(|| settle(shared, &task, session, &root));
        let deadline = Instant::now() + Duration::from_secs(10);
        while !worker.is_finished()
            && crate::status::reported(shared, &task)
                != crate::Activity::Waiting(crate::WaitReason::Retry)
        {
            assert!(Instant::now() < deadline, "missing retry");
            thread::yield_now();
        }
        let retained = !worker.is_finished()
            && matches!(
                shared.lock.register(session),
                Err(ito_sqlite::StoreError::Busy)
            );
        let paused = shared
            .service
            .submit(Request {
                scope: client.scope(),
                window: key,
                command: Command::Pause(Pause {
                    request: key.request_id().expect("id"),
                    task: row.task,
                    expected: row.control_version,
                }),
            })
            .expect("pause");
        assert_eq!(crate::fixture::receipt(&client, key), Some(paused));
        drop(edit);
        (retained, worker.join().expect("settlement"))
    });
    let current = client.task(row.task).expect("updated");
    assert_eq!(current.desired(), Desired::Paused);
    assert_eq!(current.execution(), task.execution());
    shared.stop();
    shared.announcers.join().expect("join");
    assert_eq!(
        shared
            .store
            .finish_shutdown(shared.store.history(), Duration::from_secs(10)),
        Ok(true)
    );
    shared.lock.close().expect("no registration left");
    assert_eq!(outcome, Err(StoreFailure::StalePlan.into()));
    assert!(retained);
}
