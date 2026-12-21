//! Observe the committed state from outside each process. Only one active
//! execution owns the original files, even after several interrupted grants.

use super::{Database, Origin};

pub(super) fn check(database: &Database, origin: Origin, generation: u64, rechecked: bool) {
    let totals = database.totals();
    assert_eq!(
        (totals.tasks, totals.executions, totals.claims),
        (1, generation, 1)
    );
    let db = database.reader();
    let (desired, commands, samples) = match origin {
        Origin::Pause => ("paused", 3, 1),
        Origin::Periodic | Origin::Sharing => ("run", 2, 1),
        Origin::Shutdown | Origin::SharingShutdown => ("run", 2, 2),
    };
    // Once the final writer seals a replacement, old picker slots can be
    // reclaimed. The handoff edges and revision events must all survive.
    let shared = matches!(origin, Origin::Sharing | Origin::SharingShutdown);
    let slots = if rechecked {
        1
    } else if shared {
        2
    } else {
        samples
    };
    let authorizations: u64 = db
        .query_row(
            "SELECT count(*) FROM events WHERE kind IN ('sharing_enable','sharing_configured')",
            [],
            |row| row.get(0),
        )
        .expect("policy and setting");
    assert_eq!(authorizations, 2 * u64::from(shared));
    let events = samples + u64::from(rechecked);
    let (clean, watermark, latest): (bool, u64, u64) = db
        .query_row(
            "SELECT s.clean,s.high_water,e.high_water
         FROM shutdown_marker s JOIN event_cursor e USING(singleton)",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .expect("shutdown watermark");
    assert_eq!(
        clean,
        matches!(origin, Origin::Shutdown | Origin::SharingShutdown) && generation == 1
    );
    if clean {
        assert_eq!(watermark, latest);
        assert_eq!(latest, totals.events);
    }
    assert_eq!(totals.operations, commands);
    assert_eq!(totals.receipts, commands);
    let (intent, control_version, active, files, payloads): (String, u64, u64, u64, u64) = db
        .query_row(
            "SELECT t.desired,t.control_version,e.generation,
                 (SELECT count(*) FROM file_claims WHERE execution_id=e.execution_id),
                 (SELECT count(*) FROM payload_claims WHERE execution_id=e.execution_id)
             FROM tasks t JOIN executions e USING(task_id)
             JOIN claims c ON c.execution_id=e.execution_id WHERE e.active=1",
            [],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )
        .expect("active ownership");
    assert_eq!(intent, desired);
    assert_eq!(
        (control_version, active, files, payloads),
        (commands, generation, 2, 1)
    );
    let drained: bool = db
        .query_row(
            "SELECT drained_after_resume IS NOT NULL FROM checkpoints ORDER BY serial DESC LIMIT 1",
            [],
            |row| row.get(0),
        )
        .expect("meter evidence");
    assert_eq!(
        drained,
        rechecked
            || matches!(
                origin,
                Origin::Pause | Origin::Shutdown | Origin::SharingShutdown
            )
    );
    let records: (u64, u64, u64, u64, u64, u64) = db
        .query_row(
            "SELECT (SELECT count(*) FROM checkpoints),
                (SELECT count(*) FROM events WHERE kind='checkpoint'),
                (SELECT count(*) FROM events WHERE kind='restart'),
                (SELECT count(*) FROM unmatched_creates WHERE kind='bound'),
                (SELECT count(*) FROM bindings WHERE active=1),
                (SELECT count(*) FROM restarts)",
            [],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            },
        )
        .expect("handoff records");
    assert_eq!(
        records,
        (
            slots,
            events,
            generation - 1,
            generation - 1,
            1,
            generation - 1
        )
    );
    let generation_with_slots: u64 = db
        .query_row(
            "SELECT generation FROM executions JOIN checkpoints USING(execution_id)
             GROUP BY generation HAVING count(*)=?1",
            [slots],
            |row| row.get(0),
        )
        .expect("one checkpoint owner");
    assert_eq!(
        generation_with_slots,
        if rechecked { generation } else { 1 }
    );
}
