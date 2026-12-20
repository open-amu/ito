//! One append-only entry per SQLite user_version. Preflight replays the
//! installed prefix, while upgrades apply the remaining suffix in order.

use rusqlite::{Connection, Transaction};

use super::{OpenMode, hooks};
use crate::Result;

type Check = fn(&Connection) -> Result<()>;
type Initialize = fn(&Transaction<'_>, OpenMode) -> Result<()>;

struct Migration {
    version: i32,
    scripts: &'static [&'static str],
    /// A prerequisite on the immediately preceding format. Check it before
    /// taking a backup when possible and again under the write lock.
    before: Option<Check>,
    /// Initialize existing rows once, immediately after this version's SQL.
    after: Option<Initialize>,
    /// An invariant for this format and every subsequent format.
    validate: Option<Check>,
}

const SCHEMA: &[Migration] = &[
    Migration {
        version: 1,
        scripts: &[
            include_str!("../../../migrations/001_meta.sql"),
            include_str!("../../../migrations/002_projection.sql"),
            include_str!("../../../migrations/003_acceptance.sql"),
        ],
        before: None,
        after: Some(hooks::create_profile),
        validate: None,
    },
    Migration {
        version: 2,
        scripts: &[include_str!("../../../migrations/004_store_history.sql")],
        before: None,
        after: Some(hooks::seed_history),
        validate: Some(hooks::verify_epoch),
    },
    Migration {
        version: 3,
        scripts: &[
            include_str!("../../../migrations/005_dispatch_revision.sql"),
            include_str!("../../../migrations/006_recovery.sql"),
            include_str!("../../../migrations/007_identities.sql"),
            include_str!("../../../migrations/008_event_freeze.sql"),
            include_str!("../../../migrations/009_inventory.sql"),
        ],
        before: Some(hooks::verify_legacy),
        after: None,
        validate: Some(hooks::verify_allocator),
    },
    Migration {
        version: 4,
        scripts: &[include_str!(
            "../../../migrations/010_reservation_limits.sql"
        )],
        before: None,
        after: None,
        validate: None,
    },
    Migration {
        version: 5,
        scripts: &[
            include_str!("../../../migrations/011_controls.sql"),
            include_str!("../../../migrations/012_recovery.sql"),
            include_str!("../../../migrations/013_lifecycle.sql"),
        ],
        before: None,
        after: None,
        validate: None,
    },
];

pub(in crate::open) const CURRENT: i32 = SCHEMA[SCHEMA.len() - 1].version;

fn split(version: i32) -> (&'static [Migration], &'static [Migration]) {
    SCHEMA.split_at(SCHEMA.partition_point(|step| step.version <= version))
}

impl Migration {
    fn apply_sql(&self, db: &Connection) -> Result<()> {
        for script in self.scripts {
            db.execute_batch(script)?;
        }
        Ok(())
    }
}

pub(super) fn reference(version: i32) -> Result<Connection> {
    let (installed, _) = split(version);
    let db = Connection::open_in_memory()?;
    for step in installed {
        step.apply_sql(&db)?;
    }
    Ok(db)
}

pub(super) fn validate(db: &Connection, version: i32) -> Result<()> {
    let (installed, pending) = split(version);
    for step in installed {
        if let Some(check) = step.validate {
            check(db)?;
        }
    }
    if let Some(check) = pending.first().and_then(|next| next.before) {
        check(db)?;
    }
    Ok(())
}

pub(super) fn upgrade(db: &Transaction<'_>, mode: OpenMode, version: i32) -> Result<()> {
    let (_, pending) = split(version);
    for step in pending {
        if let Some(check) = step.before {
            check(db)?;
        }
        step.apply_sql(db)?;
        if let Some(initialize) = step.after {
            initialize(db, mode)?;
        }
    }
    if !pending.is_empty() {
        db.pragma_update(None, "user_version", CURRENT)?;
    }
    Ok(())
}

#[cfg(test)]
pub(in crate::open) fn registered() -> impl Iterator<Item = (i32, &'static [&'static str])> {
    SCHEMA.iter().map(|step| (step.version, step.scripts))
}
