//! A handoff can replace the writer without changing the intent. Only
//! the new execution may supply status for that same task and version.

use super::*;
use crate::recovery::tests::restart_fixture::{Handoff, handoff};
use ito_ports::watch::WatchStore;

#[test]
fn observations_on_the_retired_execution_expire_even_at_the_same_control_version() -> Result<()> {
    let directory = crate::fixture::tempdir()?;
    let Handoff {
        store,
        scope,
        current,
        retired,
    } = handoff(&directory.path().join("log.db"))?;
    let task = current.attempt.execution.task;
    let (owner, record) = store.current(scope, task).expect("read").expect("owned");
    let fresh = StatusKey::from(&owner);
    assert_eq!(fresh.execution, current.attempt.execution.id);
    let stale = StatusKey {
        execution: retired.attempt.execution.id,
        ..fresh
    };
    let scanned = record.sequence.get();
    assert_eq!(
        store.visible_statuses(scope, Filter::Task(task), scanned, &[fresh, stale]),
        Ok(vec![VisibleStatus { key: fresh, record }])
    );
    assert_eq!(
        store.visible_statuses(scope, Filter::All, scanned, &[stale]),
        Ok(Vec::new())
    );
    store.close()
}
