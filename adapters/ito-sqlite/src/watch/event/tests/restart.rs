//! A replacement restarts its selection numbering. The rejection reason
//! belongs to the exact event, even when its execution has been retired.

use super::{Filter, NonZeroU16, read};
use crate::{
    Result, StoreError, commit, projection,
    recovery::tests::restart_fixture::{Handoff, handoff},
};
use ito_domain::SelectionVersion;
use ito_ports::store::SelectionRejection;

#[test]
fn replay_and_head_keep_distinct_refusals_of_version_one_across_a_restart() -> Result<()> {
    let directory = crate::fixture::tempdir()?;
    let Handoff {
        store,
        scope,
        current,
        ..
    } = handoff(&directory.path().join("log.db"))?;
    store.writer.transact(move |db| {
        let task =
            projection::task(db, current.attempt.execution.task)?.ok_or(StoreError::Corrupt)?;
        let key = task.selection().expect("inherited choice").key();
        commit::selection_unpinned(db, current, key)
    })?;
    let head = store.read(|db| {
        let scan = read::scan(db, scope, Filter::All, 4, NonZeroU16::MAX)?;
        let rejections = scan
            .changes
            .iter()
            .filter_map(|p| p.selection_rejection)
            .collect::<Vec<_>>();
        assert_eq!(
            rejections,
            [
                (SelectionVersion::INITIAL, SelectionRejection::NotApplied),
                (SelectionVersion::INITIAL, SelectionRejection::PinFailed),
            ]
        );
        let (head, _) = read::snapshot(db, scope, Filter::All, 100, 1)?;
        assert_eq!(head.rows, [scan.changes.last().expect("latest").clone()]);
        Ok(head)
    })?;
    store.writer.transact(|db| {
        db.execute("DELETE FROM events", [])?;
        Ok(())
    })?;
    let (rebuilt, _) = store.read(|db| read::snapshot(db, scope, Filter::All, 100, 1))?;
    assert_eq!(rebuilt.rows, head.rows);
    store.close()
}
