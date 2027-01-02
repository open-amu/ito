//! A request header describes the attachment. It cannot stand in for
//! the sealed batch or for an explicitly authorized empty replacement.

use super::*;
use ito_domain::{RequestId, SourceId, Task};
use ito_ports::{
    acceptance::{Admission, ConfigureTask, Scope, TaskSetting},
    sources::SourceBinding,
    store::StoreFailure,
};
use std::{num::NonZeroU32, sync::Arc};

fn proposal(
    store: &SqliteStore,
    scope: Scope,
    task: &Task,
    number: u64,
    batch: Option<&SealedSources>,
) -> (Request, CommitPlan) {
    let command = ConfigureTask {
        request: RequestId::new(number).expect("request"),
        task: task.execution().task,
        expected: task.control_version(),
        setting: TaskSetting::Trackers(TrackerBatch::of(batch)),
    };
    let window = store
        .issue_window(scope, NonZeroU32::new(10).expect("ttl"))
        .expect("window");
    (
        Request {
            scope,
            window,
            command: Command::ConfigureTask(command.clone()),
        },
        CommitPlan::configure_task(task, command).expect("edit"),
    )
}

#[test]
fn neither_an_empty_header_nor_a_different_attachment_can_replay_a_tracker_edit() -> Result<()> {
    let (_temp, store, scope, owner) = create(true)?;
    let task = store.task(scope, owner.task).expect("read").expect("owned");
    let next = Arc::new(sealed(owner, 2));
    let (request, plan) = proposal(&store, scope, &task, 8, Some(&next));
    let wrong = SourceBinding {
        source: SourceId::new(32).expect("other"),
        ..owner
    };
    let rejected = || {
        let invalid = StoreFailure::InvalidPlan;
        assert_eq!(store.prepare(request.clone()), Err(invalid));
        assert_eq!(store.commit(request.clone(), plan.clone()), Err(invalid));
        for batch in [
            None,
            Some(Arc::new(sealed(wrong, 2))),
            Some(Arc::new(sealed(owner, 3))),
        ] {
            assert_eq!(
                store.prepare_trackers(request.clone(), batch.clone()),
                Err(invalid)
            );
            assert_eq!(
                store.commit_trackers(request.clone(), plan.clone(), batch),
                Err(invalid)
            );
        }
    };
    rejected();
    assert_eq!(store.task(scope, owner.task), Ok(Some(task.clone())));
    assert_eq!(
        store.load_sources(scope, owner.task),
        Ok(Some(sealed(owner, 1)))
    );
    assert_eq!(
        store.prepare_trackers(request.clone(), Some(next.clone())),
        Ok(Admission::Intent(Some(task)))
    );
    let changed = store
        .commit_trackers(request.clone(), plan.clone(), Some(next.clone()))
        .expect("commit");
    rejected();
    assert_eq!(
        store.load_sources(scope, owner.task),
        Ok(Some(sealed(owner, 2)))
    );
    let (clear, empty) = proposal(&store, scope, plan.next(), 9, None);
    assert_eq!(store.prepare(clear.clone()), Err(StoreFailure::InvalidPlan));
    let cleared = store
        .commit_trackers(clear.clone(), empty.clone(), None)
        .expect("clear");
    assert_eq!(
        store.commit(clear.clone(), empty.clone()),
        Err(StoreFailure::InvalidPlan)
    );
    assert_eq!(store.commit_trackers(clear, empty, None), Ok(cleared));
    assert_eq!(
        store.prepare_trackers(request.clone(), Some(next.clone())),
        Ok(Admission::Replay(changed))
    );
    assert_eq!(
        store.commit_trackers(request.clone(), plan.clone(), Some(next.clone())),
        Ok(changed)
    );
    rejected();
    assert_eq!(store.load_sources(scope, owner.task), Ok(None));
    assert_eq!(
        store
            .task(scope, owner.task)
            .expect("current")
            .expect("owner")
            .control_version(),
        cleared.control_version
    );
    store.authorize(scope.principal).expect("revoke");
    assert_eq!(
        store.prepare_trackers(request, Some(next)),
        Err(StoreFailure::Unauthorized)
    );
    store.close()
}
