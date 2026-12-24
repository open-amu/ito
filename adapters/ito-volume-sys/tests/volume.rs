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

#[cfg(target_os = "macos")]
#[test]
fn requesting_writeback_preserves_the_cursor_and_bytes_and_allows_sync() -> io::Result<()> {
    use std::io::{Seek, SeekFrom, Write};
    use std::os::unix::fs::{FileExt, OpenOptionsExt};

    const BYTES: &[u8] = b"payload";
    let path = std::env::temp_dir().join(format!("ito-writeback-{}", std::process::id()));
    let mut file = File::options()
        .create_new(true)
        .read(true)
        .write(true)
        .mode(0o600)
        .open(&path)?;
    // Unlink before any assertions so the last close always reclaims the file.
    std::fs::remove_file(path)?;
    file.write_all(BYTES)?;
    file.seek(SeekFrom::Start(2))?;

    ito_volume_sys::request_writeback(&file)?;
    assert_eq!(file.stream_position()?, 2);
    assert_eq!(file.metadata()?.len(), BYTES.len() as u64);
    let mut actual = [0; BYTES.len()];
    file.read_exact_at(&mut actual, 0)?;
    assert_eq!(actual.as_slice(), BYTES);
    file.sync_all()
}
