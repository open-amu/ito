//! Reject incompatible identities, schemas and epoch histories before changing the store.

use rusqlite::Connection;

use super::{create_mode, epoch, existing_mode, fixtures, profile, restore_mode};
use crate::open::{OpenMode, backup, reader, writer};
use crate::{Result, StoreError};

#[test]
fn identity_and_format_must_match_before_changing_the_file() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("state.db");
    fixtures::v1_request_window(&path)?;
    let bytes = std::fs::read(&path)?;
    let wrong_profile = OpenMode::Existing {
        profile: profile(8),
        epoch: epoch(11),
    };
    let wrong_epoch = OpenMode::Existing {
        profile: profile(7),
        epoch: epoch(12),
    };
    assert!(matches!(
        writer(&path, wrong_profile),
        Err(StoreError::WrongProfile)
    ));
    assert!(matches!(
        writer(&path, wrong_epoch),
        Err(StoreError::WrongEpoch)
    ));
    assert_eq!(std::fs::read(&path)?, bytes);
    assert!(!dir.path().join("state.db.before-v1.bak").exists());

    Connection::open(&path)?.pragma_update(None, "user_version", 99)?;
    let bytes = std::fs::read(&path)?;
    assert!(matches!(
        writer(&path, existing_mode()),
        Err(StoreError::UnsupportedFormat)
    ));
    assert!(matches!(reader(&path), Err(StoreError::UnsupportedFormat)));
    assert_eq!(std::fs::read(&path)?, bytes);
    Ok(())
}

#[test]
fn a_dropped_guard_invalidates_even_a_recognized_version() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("state.db");
    fixtures::v1_request_window(&path)?;
    Connection::open(&path)?.execute_batch("DROP TRIGGER guard_create_attempt")?;
    let bytes = std::fs::read(&path)?;
    assert!(matches!(
        writer(&path, existing_mode()),
        Err(StoreError::UnsupportedFormat)
    ));
    assert_eq!(std::fs::read(&path)?, bytes);
    Ok(())
}

#[test]
fn a_header_identity_must_agree_with_the_durable_epoch_history() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("state.db");
    writer(&path, create_mode())?.execute("UPDATE store_meta SET store_epoch = 12", [])?;
    let unexpected = OpenMode::Existing {
        profile: profile(7),
        epoch: epoch(12),
    };
    assert!(matches!(
        writer(&path, unexpected),
        Err(StoreError::Corrupt)
    ));
    Ok(())
}

#[test]
fn the_current_store_requires_reservation_limits_and_both_lookup_indexes() -> Result<()> {
    for fault in [
        "DROP TABLE reservation_limits",
        "DROP INDEX reservation_principal_expiry",
        "DROP INDEX reservation_output",
    ] {
        let dir = crate::fixture::tempdir()?;
        let path = dir.path().join("state.db");
        writer(&path, create_mode())?.execute_batch(fault)?;
        assert!(matches!(
            writer(&path, existing_mode()),
            Err(StoreError::UnsupportedFormat)
        ));
    }
    Ok(())
}

#[test]
fn an_unrepresentable_epoch_is_rejected_before_reserving_the_file() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("state.db");
    let mode = OpenMode::Create {
        profile: profile(7),
        epoch: epoch(u64::MAX),
    };
    assert!(matches!(writer(&path, mode), Err(StoreError::OutOfRange)));
    assert!(!path.exists());
    Ok(())
}

#[test]
fn out_of_range_epochs_cannot_reserve_files_or_consume_backups() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("state.db");
    let high = i32::MAX as u64 + 1;
    let mode = OpenMode::Create {
        profile: profile(7),
        epoch: epoch(high),
    };
    assert!(matches!(writer(&path, mode), Err(StoreError::OutOfRange)));
    assert!(!path.exists());
    let copy = dir.path().join("copy.db");
    backup(&writer(&path, create_mode())?, &copy)?;
    assert!(matches!(
        writer(&copy, restore_mode(high)),
        Err(StoreError::OutOfRange)
    ));
    writer(&copy, restore_mode(high - 1))?;
    Ok(())
}

#[test]
fn v2_with_prior_restore_and_live_identities_requires_independent_verification() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("state.db");
    fixtures::v2_writer_history(&path)?.execute_batch(
        "INSERT INTO store_epochs VALUES (12,11,'restored');
         UPDATE store_meta SET store_epoch=12;",
    )?;
    let before = std::fs::read(&path)?;
    let mode = OpenMode::Existing {
        profile: profile(7),
        epoch: epoch(12),
    };
    assert!(matches!(
        writer(&path, mode),
        Err(StoreError::AmbiguousHistory)
    ));
    assert_eq!(std::fs::read(&path)?, before);
    Ok(())
}
