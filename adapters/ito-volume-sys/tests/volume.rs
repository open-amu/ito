//! Volume queries borrow the directory without invalidating the caller's handle.
#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::{fs::File, io};

use ito_volume_sys::volume_id;

#[test]
fn repeated_queries_and_independent_opens_share_the_same_volume() -> io::Result<()> {
    let directory = File::open(std::env::temp_dir())?;
    let volume = volume_id(&directory)?;
    assert_ne!(volume.uuid(), [0; 16]);
    assert_eq!(volume_id(&directory)?, volume);
    assert_eq!(volume_id(&File::open(std::env::temp_dir())?)?, volume);
    assert!(directory.metadata()?.is_dir());
    Ok(())
}

#[test]
fn a_regular_file_cannot_stand_in_for_a_root() -> io::Result<()> {
    let file = File::open("Cargo.toml")?;
    let error = volume_id(&file).expect_err("directory required");
    assert_eq!(error.kind(), io::ErrorKind::NotADirectory);
    assert!(file.metadata()?.is_file());
    Ok(())
}
