//! An opener must retain the object used to choose the profile lock.
//! Neither sync failure can undo a visible main file reservation.

use super::*;
use std::{fs, process::Command};

#[test]
fn the_stored_name_and_object_stay_pinned_while_choosing_the_lock() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("original database.db");
    reserve(&path)?;
    // NTFS can disable 8.3 names per volume. The command then reports
    // the original spelling and we still verify handle lifetime.
    let result = Command::new("cmd.exe")
        .current_dir(dir.path())
        .args(["/d", "/c", "for %I in (*.db) do @echo %~snxI"])
        .output()?;
    assert!(result.status.success());
    let alias = String::from_utf8(result.stdout).expect("ASCII fixture");
    assert!(
        alias.trim().ends_with(".db") || alias.trim().ends_with(".DB"),
        "{alias:?}"
    );
    let (resolved, pins) = resolve(&dir.path().join(alias.trim()), false)?;
    assert_eq!(resolved, path);
    let moved = dir.path().join("moved.db");
    assert!(fs::rename(&path, &moved).is_err());
    drop(pins);
    fs::rename(path, moved)?;
    Ok(())
}

#[test]
fn either_failed_flush_leaves_the_reservation_with_unknown_durability() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("state.db");
    let directory = Directory::open(&path)?;
    let file = create(&directory.parent, leaf(&path)?)?;
    let read_only = File::open(&path)?;
    let flush = open::flush_handle(&directory.parent)?;
    for (main, parent) in [(&read_only, &flush), (&file, &file)] {
        assert!(matches!(
            sync_reservation(main, parent),
            Err(StoreError::OutcomeUnknown)
        ));
        assert!(matches!(reserve(&path), Err(StoreError::AlreadyExists)));
        assert_eq!(path.metadata()?.len(), 0);
    }
    Ok(())
}
