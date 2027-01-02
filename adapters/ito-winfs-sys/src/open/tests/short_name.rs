//! NTFS can resolve a short alias even though enumeration lists only the
//! long name. Exclusive creation must leave that object intact.

use std::{
    env,
    os::windows::{ffi::OsStrExt, io::AsRawHandle},
};

use windows_sys::Win32::{
    Foundation::{ERROR_FILE_EXISTS, GENERIC_READ, GENERIC_WRITE},
    Storage::FileSystem::{DELETE, SetFileShortNameW},
};

use super::*;
use crate::{Failure, check_ntfs, classify, handles};

#[test]
fn a_short_alias_blocks_exclusive_creation_without_replacing_the_file() -> io::Result<()> {
    assert_eq!(env::var("GITHUB_ACTIONS").as_deref(), Ok("true"));
    assert_eq!(env::var("ITO_WINDOWS_ADMIN").as_deref(), Ok("1"));

    let scratch = tempfile::tempdir()?;
    let parent = pin(scratch.path())?;
    check_ntfs(&parent)?;
    let long = OsStr::new("original managed payload.bin");
    let alias = OsStr::new("ITOALIAS.BIN");
    let mut original = child(&parent, long, Kind::CreateFile)?;
    original.write_all(b"original")?;
    let identity = handles::identity(&original)?;
    drop(original);
    assert!(!entry_exists(&parent, alias)?);

    // Reopen only this fixture with DELETE access, which a live managed
    // handle denies. Close it again before testing the actual collision.
    let setter = File::options()
        .access_mode(GENERIC_READ | GENERIC_WRITE | DELETE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(scratch.path().join(long))?;
    assert_eq!(handles::identity(&setter)?, identity);
    let wide: Vec<_> = alias.encode_wide().chain([0]).collect();
    // SAFETY: The unique fixture handle and terminated UTF-16 name stay
    // live for this synchronous call. Windows retains neither.
    #[expect(unsafe_code, reason = "assign a deterministic NTFS short name")]
    if unsafe { SetFileShortNameW(setter.as_raw_handle(), wide.as_ptr()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    drop(setter);

    assert!(entry_exists(&parent, alias)?);
    assert_eq!(
        handles::identity(&child(&parent, alias, Kind::Read)?)?,
        identity
    );
    let error = child(&parent, alias, Kind::CreateFile).expect_err("short name is occupied");
    assert_eq!(error.raw_os_error(), Some(ERROR_FILE_EXISTS as i32));
    assert_eq!(classify(&error), Failure::Unauthorized);
    for name in [long, alias] {
        let mut file = child(&parent, name, Kind::Read)?;
        assert_eq!(handles::identity(&file)?, identity);
        assert_eq!(handles::normalized_name(&file)?, long);
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        assert_eq!(bytes, b"original");
    }
    assert_eq!(
        entries(&parent)?.collect::<io::Result<Vec<_>>>()?,
        [(long.to_owned(), identity.1)]
    );
    let mut entries = fs::read_dir(scratch.path())?;
    assert_eq!(entries.next().expect("original entry")?.file_name(), long);
    assert!(entries.next().is_none());
    drop((entries, parent));
    scratch.close()
}
