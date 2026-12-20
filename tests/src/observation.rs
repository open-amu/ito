//! Use independent readers so assertions cannot see uncommitted writes.

use rusqlite::{Connection, OpenFlags};

use crate::Database;

impl Database {
    /// A new read-only connection that cannot see uncommitted writer state.
    pub fn reader(&self) -> Connection {
        Connection::open_with_flags(self.path(), OpenFlags::SQLITE_OPEN_READ_ONLY)
            .expect("independent reader")
    }

    /// Count all durable results of acceptance in one independent snapshot.
    pub fn totals(&self) -> Totals {
        self.reader()
            .query_row(
                "SELECT (SELECT count(*) FROM tasks),
                    (SELECT count(*) FROM executions),
                    (SELECT count(*) FROM claims),
                    (SELECT count(*) FROM operations),
                    (SELECT count(*) FROM receipts),
                    (SELECT count(*) FROM outbox),
                    (SELECT count(*) FROM events)",
                [],
                |row| {
                    Ok(Totals {
                        tasks: row.get(0)?,
                        executions: row.get(1)?,
                        claims: row.get(2)?,
                        operations: row.get(3)?,
                        receipts: row.get(4)?,
                        effects: row.get(5)?,
                        events: row.get(6)?,
                    })
                },
            )
            .expect("read acceptance results")
    }

    /// Every persisted stop target, ordered by binding lifetime.
    pub fn stops(&self) -> Vec<u64> {
        self.reader()
            .prepare("SELECT binding_id FROM outbox WHERE kind='stop' ORDER BY binding_id")
            .expect("stop targets")
            .query_map([], |row| row.get(0))
            .expect("query")
            .collect::<Result<_, _>>()
            .expect("all stops")
    }
}

/// Row counts for the independently observable pieces of one transaction.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Totals {
    /// User intents.
    pub tasks: u64,
    /// Execution identities.
    pub executions: u64,
    /// Synthetic output reservations.
    pub claims: u64,
    /// Accepted operations.
    pub operations: u64,
    /// Replayable responses.
    pub receipts: u64,
    /// Durable actions.
    pub effects: u64,
    /// Revision events.
    pub events: u64,
}

impl Totals {
    /// Each new task starts with one execution, claim, operation, receipt, effect and event.
    pub fn created(count: u64) -> Self {
        Self {
            tasks: count,
            executions: count,
            claims: count,
            operations: count,
            receipts: count,
            effects: count,
            events: count,
        }
    }
}
