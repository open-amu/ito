//! A valid direct grant cannot authorize a different task, operation,
//! or piece outside the granted file. The submitted plan is single-use.

use super::*;
use ito_ports::acceptance::Pause;

#[test]
fn the_original_grant_only_authorizes_its_own_damage_plan() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let (store, f, scope) = ready(&dir.path().join("profile.db"))?;
    let task = f.task()?;
    let original = grant(&store, &task, scope);
    let mut elsewhere = task.execution();
    elsewhere.task = TaskId::new(32).expect("another task");
    let other = Task::rebuild_retirement(
        task.download(),
        elsewhere,
        task.revision(),
        task.desired(),
        Some(original.selection.manifest_id),
    )
    .expect("retired")
    .rebuild_selection_progress(task.progress().expect("complete"), None)
    .expect("inherited");
    let pause = CommitPlan::pause(
        &task,
        Pause {
            request: ito_domain::RequestId::new(21).expect("pause"),
            task: task.execution().task,
            expected: task.control_version(),
        },
    )
    .expect("wrong write");
    let submit = |plan| store.invalidate_completion(scope, original, plan);
    assert_eq!(submit(damage_plan(&other, 1)), Err(StoreFailure::StalePlan));
    assert_eq!(submit(damage_plan(&task, 0)), Err(StoreFailure::OutOfRange));
    assert_eq!(submit(pause.clone()), Err(StoreFailure::InvalidPlan));
    let mut stale = original;
    stale.source = ito_ports::playback::PlaybackSource::Direct(ito_domain::Execution {
        id: ito_domain::ExecutionId::new(85).expect("stale"),
        ..task.execution()
    });
    assert_eq!(
        store.invalidate_completion(scope, stale, pause),
        Err(StoreFailure::StalePlan)
    );
    assert_eq!(f.task()?, task);
    let plan = damage_plan(&task, 1);
    // Reverse the mismatch. The plan now names the real task in the
    // database, so checking only the plan and its claim would succeed.
    let tx = f.db.unchecked_transaction()?;
    assert!(matches!(
        commit::invalidation::record(&tx, &other, original.file, &plan),
        Err(StoreError::StalePlan)
    ));
    tx.rollback()?;
    assert_eq!(submit(plan.clone()), Ok(()));
    assert_eq!(submit(plan.clone()), Err(StoreFailure::StalePlan));
    assert_eq!(&f.task()?, plan.next());
    drop(f);
    store.close()
}
