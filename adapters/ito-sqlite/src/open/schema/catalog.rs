//! One append-only entry per SQLite user_version. Preflight replays the
//! installed prefix, while upgrades apply the remaining suffix in order.

mod add_windows;
mod apply;
mod exits;
mod invalidations;
mod recheck;
mod retirement;

pub(super) use apply::{reference, upgrade, validate};
use rusqlite::{Connection, Transaction};

use super::{OpenMode, hooks};
use crate::Result;

type Check = fn(&Connection) -> Result<()>;
type Initialize = fn(&Transaction<'_>, OpenMode) -> Result<()>;

struct Migration {
    schema_version: i32,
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
        schema_version: 1,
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
        schema_version: 2,
        scripts: &[include_str!("../../../migrations/004_store_history.sql")],
        before: None,
        after: Some(hooks::seed_history),
        validate: Some(hooks::verify_epoch),
    },
    Migration {
        schema_version: 3,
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
        schema_version: 4,
        scripts: &[include_str!(
            "../../../migrations/010_reservation_limits.sql"
        )],
        before: None,
        after: None,
        validate: None,
    },
    Migration {
        schema_version: 5,
        scripts: &[
            include_str!("../../../migrations/011_controls.sql"),
            include_str!("../../../migrations/012_recovery.sql"),
            include_str!("../../../migrations/013_lifecycle.sql"),
        ],
        before: None,
        after: None,
        validate: None,
    },
    Migration {
        schema_version: 6,
        scripts: &[
            include_str!("../../../migrations/014_files.sql"),
            include_str!("../../../migrations/015_watch.sql"),
            include_str!("../../../migrations/016_shutdown.sql"),
            include_str!("../../../migrations/017_stop_pages.sql"),
        ],
        before: Some(hooks::verify_v5_stops),
        after: None,
        validate: Some(hooks::verify_v6),
    },
    Migration {
        schema_version: 7,
        scripts: &[
            include_str!("../../../migrations/018_selection_events.sql"),
            include_str!("../../../migrations/019_selections.sql"),
            include_str!("../../../migrations/020_selection_controls.sql"),
        ],
        before: None,
        after: None,
        validate: Some(crate::selection::validate),
    },
    Migration {
        schema_version: 8,
        scripts: &[
            include_str!("../../../migrations/021_restart.sql"),
            include_str!("../../../migrations/022_checkpoints.sql"),
        ],
        before: None,
        after: None,
        validate: Some(crate::checkpoint::validate),
    },
    Migration {
        schema_version: 9,
        scripts: &[include_str!("../../../migrations/023_restart_sources.sql")],
        before: Some(crate::checkpoint::verify_v8),
        after: None,
        validate: Some(crate::checkpoint::validate_sources),
    },
    Migration {
        schema_version: 10,
        scripts: &[
            include_str!("../../../migrations/024_sharing_meter.sql"),
            include_str!("../../../migrations/025_sharing.sql"),
        ],
        before: None,
        after: None,
        validate: Some(crate::checkpoint::validate_sharing),
    },
    Migration {
        schema_version: 11,
        scripts: &[
            include_str!("../../../migrations/026_network.sql"),
            include_str!("../../../migrations/027_network_sessions.sql"),
            include_str!("../../../migrations/028_network_session_guards.sql"),
            include_str!("../../../migrations/029_network_sources.sql"),
            include_str!("../../../migrations/030_metadata_sources.sql"),
            include_str!("../../../migrations/031_tracker_budget.sql"),
        ],
        before: None,
        after: Some(|db, _| crate::network::validate(db)),
        validate: Some(crate::network::validate),
    },
    Migration {
        schema_version: 12,
        scripts: &[include_str!("../../../migrations/032_session_exits.sql")],
        before: None,
        after: Some(|db, _| exits::validate(db)),
        validate: Some(exits::validate),
    },
    Migration {
        schema_version: 13,
        scripts: &[include_str!("../../../migrations/033_create_exits.sql")],
        before: None,
        after: Some(|db, _| exits::validate_creates(db)),
        validate: Some(exits::validate_creates),
    },
    Migration {
        schema_version: 14,
        scripts: &[
            include_str!("../../../migrations/034_metainfo.sql"),
            include_str!("../../../migrations/035_preselection.sql"),
            include_str!("../../../migrations/036_retirement.sql"),
            include_str!("../../../migrations/037_network_shares.sql"),
        ],
        before: None,
        after: Some(|db, _| {
            retirement::validate(db)?;
            crate::network::validate(db)
        }),
        validate: Some(retirement::validate),
    },
    Migration {
        schema_version: 15,
        scripts: &[include_str!("../../../migrations/038_completion.sql")],
        before: None,
        after: Some(|db, _| crate::projection::completion::validate(db)),
        validate: Some(crate::projection::completion::validate),
    },
    Migration {
        schema_version: 16,
        scripts: &[include_str!("../../../migrations/039_process_lock.sql")],
        before: None,
        after: Some(|db, _| hooks::check_process_lock(db)),
        validate: Some(hooks::check_process_lock),
    },
    Migration {
        schema_version: 17,
        scripts: &[
            include_str!("../../../migrations/040_completion_invalidations.sql"),
            include_str!("../../../migrations/041_torrent_names.sql"),
            include_str!("../../../migrations/042_saved_files.sql"),
            include_str!("../../../migrations/043_host_tasks.sql"),
            include_str!("../../../migrations/044_source_keys.sql"),
            include_str!("../../../migrations/045_recheck.sql"),
            include_str!("../../../migrations/046_replacement.sql"),
            include_str!("../../../migrations/047_exit_reviews.sql"),
            include_str!("../../../migrations/048_sharing_intents.sql"),
            include_str!("../../../migrations/049_exports.sql"),
            include_str!("../../../migrations/050_deletions.sql"),
            include_str!("../../../migrations/051_task_commands.sql"),
            include_str!("../../../migrations/052_task_settings.sql"),
            include_str!("../../../migrations/053_transfer_continuity.sql"),
            include_str!("../../../migrations/054_tracker_edits.sql"),
            include_str!("../../../migrations/055_optional_rates.sql"),
            include_str!("../../../migrations/056_session_grants.sql"),
            include_str!("../../../migrations/057_import_limits.sql"),
            include_str!("../../../migrations/058_file_members.sql"),
            include_str!("../../../migrations/059_named_members.sql"),
            include_str!("../../../migrations/060_member_evidence.sql"),
        ],
        before: None,
        after: Some(|db, _| {
            crate::keys::initialize(db)?;
            crate::network::initialize(db)?;
            crate::network::validate(db)?;
            validate_current(db)
        }),
        validate: Some(validate_current),
    },
];

fn validate_current(db: &Connection) -> Result<()> {
    exits::validate_reviews(db)?;
    crate::keys::validate(db)?;
    add_windows::validate(db)?;
    invalidations::validate(db)?;
    recheck::validate(db)?;
    crate::projection::settings::validate(db)?;
    crate::sources::metainfo::validate_names(db)?;
    crate::selection::validate_add(db)?;
    crate::export::validate(db)?;
    crate::deletion::validate(db)?;
    crate::selection::saved::validate(db)
}

pub(in crate::open) const CURRENT: i32 = SCHEMA[SCHEMA.len() - 1].schema_version;

fn split(schema_version: i32) -> (&'static [Migration], &'static [Migration]) {
    SCHEMA.split_at(SCHEMA.partition_point(|step| step.schema_version <= schema_version))
}

#[cfg(test)]
pub(in crate::open) fn registered() -> impl Iterator<Item = (i32, &'static [&'static str])> {
    SCHEMA
        .iter()
        .map(|step| (step.schema_version, step.scripts))
}
