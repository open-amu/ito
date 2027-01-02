//! Inspect durable ownership separately from the replacement host. A
//! successful new read cannot establish what was sealed before the kill.

use super::*;

// Inspect the retirement before reopening. Otherwise a new writer could
// silently replace a missing seal or issue the claimed grant itself.
pub(super) fn retirement(db: &Database, barrier: &Barrier, reassigned: bool) {
    let totals = db.totals();
    // Nine creations, the initial handoff and the yield. Only returning
    // the ninth slot adds a pause and one more handoff.
    let count = 11 + u64::from(reassigned);
    assert_eq!((totals.executions, totals.effects), (count, count));
    // The replacement's first seal collects the origin bitmap. In both
    // cases check the one that must still own the durable progress.
    let calls: u64 = db
        .reader()
        .query_row(
            "SELECT (SELECT count(*) FROM attempts WHERE execution_id=x.execution_id)
             FROM executions x JOIN tasks t USING(task_id) JOIN retirements r USING(execution_id)
             JOIN events e ON e.seq=r.event_seq AND e.task_id=x.task_id AND e.revision=r.revision
             JOIN checkpoints c ON c.execution_id=CASE WHEN ?4 THEN x.execution_id ELSE r.origin END
                              AND c.serial=coalesce(t.checkpoint_serial,r.meter_serial)
             WHERE x.task_id=?1 AND x.execution_id=?2 AND x.generation=3 AND x.active=1
               AND r.meter_execution=r.origin AND r.intent='run' AND r.control_version=?3
               AND e.kind='retire' AND e.desired='run' AND e.control_version=?3
               AND e.creation='ready' AND e.selection_status='pending'
               AND e.completion='incomplete' AND e.verified_bytes=16384 AND e.wanted_bytes=16391
               AND t.desired='run' AND t.control_version=?3 AND (t.checkpoint_serial IS NOT NULL)=?4
               AND (SELECT count(*) FROM bindings WHERE execution_id=x.execution_id AND active=1)=?4
               AND c.verified=X'01'",
            [
                barrier.task.get(),
                barrier.writer,
                barrier.control,
                u64::from(reassigned),
            ],
            |row| row.get(0),
        )
        .expect("retirement copied the sealed partial choice");
    assert_eq!(calls, u64::from(reassigned));
}

pub(super) fn claims(db: &Database, root: &ManagedDir, barrier: &Barrier, reassigned: bool) {
    let totals = db.totals();
    assert_eq!((totals.tasks, totals.claims), (9, 9));
    // One independent create and choice, eight atomic adds, optional pause.
    let edits = 10 + u64::from(reassigned);
    assert_eq!((totals.operations, totals.receipts), (edits, edits));
    let held: u64 = db.reader().query_row(
        "SELECT count(*) FROM claims k JOIN executions x USING(task_id,execution_id)
         JOIN file_claims f USING(execution_id) JOIN payload_claims p USING(execution_id)
         JOIN executions first ON first.task_id=x.task_id AND first.generation=1
         JOIN file_manifests m ON m.execution_id=first.execution_id AND m.container_token=f.container_token
         JOIN artifacts a ON a.execution_id=first.execution_id AND a.file_token=f.file_token
         JOIN payloads b ON b.execution_id=first.execution_id AND b.file_token=p.file_token
         WHERE x.task_id=?1 AND x.active=1",
        [barrier.task.get()], |row| row.get(0),
    ).expect("held files");
    assert_eq!(held, 2, "boundary and control with the original payload");
    let (path, edge) = completion::members(db, root.path(), barrier);
    assert_eq!(fs::read(path).expect("file"), vec![b'a'; PREFIX]);
    assert_eq!(fs::read(edge).expect("boundary"), b"XYZ");
}

pub(super) fn lose_exit_proof(db: &Database) {
    let sealed: u64 = db
        .reader()
        .query_row(
            "SELECT count(*) FROM tasks t JOIN executions x USING(task_id)
         JOIN checkpoints c ON c.execution_id=x.execution_id AND c.serial=t.checkpoint_serial
         JOIN bindings b ON b.execution_id=x.execution_id
         WHERE x.active=1 AND b.active=1 AND t.desired='run'",
            [],
            |row| row.get(0),
        )
        .expect("settled writers");
    assert_eq!(sealed, 8);
    let sidecar = db.path().with_extension("db.ito-life");
    let old = db.path().with_extension("old");
    crash::retry_busy(
        || fs::rename(&sidecar, &old),
        |error| error.raw_os_error() == Some(32),
    )
    .expect("remove coverage after the kill");
}

pub(super) fn check_restarts(db: &Database, task: TaskId) {
    let (total, others): (u64, u64) = db.reader().query_row(
        "SELECT count(*), count(DISTINCT x.task_id) FILTER (WHERE x.task_id != ?1 AND x.generation=2)
         FROM restarts r JOIN executions x USING(execution_id)",
        [task.get()], |row| Ok((row.get(0)?, row.get(1)?)),
    ).expect("restarted from checkpoint");
    assert_eq!((total, others), (8, 8));
}
