//! Verify both write-time constraints and independent reconstruction of
//! damaged rows, even when schema guards have been restored byte-for-byte.

use super::{FixedClock, create, existing, first, original, settings};
use crate::{Result, SqliteStore, StoreError, network, open};
use ito_domain::{DomainError, NetworkConditions, NetworkPolicy};
use ito_ports::{network::NetworkStore, store::StoreFailure};
use rusqlite::{Connection, ErrorCode};

const INVALID_FIELDS: &[&str] = &[
    "capabilities=32768",
    "capabilities=-1",
    "capabilities=0",
    "connection_limit=NULL",
    "download_limit=NULL",
    "upload_limit=NULL",
    "connection_limit=0,requested_connections=0",
    "connection_limit=-1",
    "connection_limit=2",
    "requested_connections=0",
    "requested_connections=NULL",
    "requested_connections=2147483648",
    "download_limit=0",
    "upload_limit=0",
    "connection_limit=2147483648",
    "download_limit=2147483648",
    "upload_limit=2147483648",
    "connection_limit=4294967295",
    "download_limit=4294967294",
    "upload_limit=4294967296",
    "metered=2",
    "low_battery=-1",
    "paused=2",
    "switching=2",
    "budget_shares=0",
    "budget_shares=256",
];

pub(in crate::network) fn rejected(db: &Connection, sql: &str) {
    let error = db.execute(sql, []).expect_err("invalid policy accepted");
    assert_eq!(
        error.sqlite_error_code(),
        Some(ErrorCode::ConstraintViolation),
        "{sql}"
    );
}

#[test]
fn sqlite_rejects_invalid_limits_flags_and_nonsequential_or_empty_edits() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let db = open::writer(&dir.path().join("profile.db"), create())?;
    for sql in [
        "DELETE FROM network_policy",
        "INSERT OR REPLACE INTO network_policy(singleton,store_epoch) VALUES(1,11)",
        "UPDATE network_policy SET paused=1",
        "UPDATE network_policy SET network_version=3, paused=1",
        "UPDATE network_policy SET network_version=2",
        "UPDATE network_policy SET network_version=2, store_epoch=12, paused=1",
        "UPDATE network_policy SET network_version=2, capabilities=1",
        "UPDATE network_policy SET network_version=2, paused=1, budget_shares=2",
    ] {
        rejected(&db, sql);
    }
    let edit = first(original());
    network::commit(&db, original(), &edit)?;
    for field in INVALID_FIELDS {
        rejected(
            &db,
            &format!("UPDATE network_policy SET network_version=3, {field}"),
        );
    }
    rejected(&db, "UPDATE network_policy SET network_version=3");
    rejected(&db, "UPDATE network_policy SET network_version=1, paused=1");
    assert_eq!(&network::record::load(&db)?, edit.next());
    Ok(())
}

pub(in crate::network) fn inject(db: &Connection, trigger: &str, sql: &str) -> Result<()> {
    let definition: String = db.query_row(
        "SELECT sql FROM sqlite_schema WHERE type='trigger' AND name=?1",
        [trigger],
        |r| r.get(0),
    )?;
    db.execute_batch("PRAGMA foreign_keys=OFF; PRAGMA ignore_check_constraints=ON;")?;
    db.execute_batch(&format!("DROP TRIGGER {trigger}; {sql}; {definition}"))?;
    db.execute_batch("PRAGMA ignore_check_constraints=OFF; PRAGMA foreign_keys=ON;")?;
    Ok(())
}

#[test]
fn reopening_rebuilds_even_when_the_schema_is_intact() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    for (case, field) in INVALID_FIELDS
        .iter()
        .copied()
        .chain([
            "network_version=1",
            "network_version=0",
            "network_version=-1",
            "store_epoch=12",
            "capabilities=0,connection_limit=NULL,download_limit=NULL,upload_limit=NULL",
        ])
        .enumerate()
    {
        let path = dir.path().join(format!("profile-{case}.db"));
        let db = open::writer(&path, create())?;
        network::commit(&db, original(), &first(original()))?;
        inject(
            &db,
            "guard_network_policy",
            &format!("UPDATE network_policy SET {field}"),
        )?;
        assert!(
            matches!(network::validate(&db), Err(StoreError::Corrupt)),
            "{field}"
        );
        drop(db);
        assert!(
            matches!(
                open::writer(&path, existing(original())),
                Err(StoreError::Corrupt)
            ),
            "{field}"
        );
    }
    Ok(())
}

#[test]
fn a_missing_singleton_is_never_filled_in_or_treated_as_an_initial_profile() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("profile.db");
    let db = open::writer(&path, create())?;
    inject(&db, "preserve_network_policy", "DELETE FROM network_policy")?;
    drop(db);
    assert!(matches!(
        open::writer(&path, existing(original())),
        Err(StoreError::Corrupt)
    ));
    Ok(())
}

#[test]
fn the_last_representable_version_round_trips_without_resetting_or_wrapping() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("profile.db");
    let db = open::writer(&path, create())?;
    inject(
        &db,
        "guard_network_policy",
        "UPDATE network_policy SET network_version=9223372036854775807",
    )?;
    drop(db);
    let store = SqliteStore::open(&path, existing(original()), FixedClock)?;
    let policy = store.network_policy(original()).expect("valid ceiling");
    assert_eq!(policy.network_version().get(), i64::MAX as u64);
    assert_eq!(
        policy.configure(settings(), NetworkConditions::default()),
        Err(DomainError::VersionExhausted)
    );
    assert_ne!(policy, NetworkPolicy::initial());
    assert_eq!(
        policy.configure(policy.settings(), policy.conditions()),
        Ok(None)
    );
    Ok(())
}

#[test]
fn an_invalid_barrier_is_never_coerced_into_a_network_permission() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("profile.db");
    let store = SqliteStore::open(&path, create(), FixedClock)?;
    Connection::open(&path)?.execute_batch(
        "PRAGMA ignore_check_constraints=ON; UPDATE recovery_barrier SET verified=2;",
    )?;
    assert_eq!(store.network_ready(original()), Err(StoreFailure::Corrupt));
    store.close()?;
    assert!(matches!(
        SqliteStore::open(&path, existing(original()), FixedClock),
        Err(StoreError::Corrupt)
    ));
    Ok(())
}
