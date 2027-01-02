//! A persistent seal binds an initially empty root to one profile, even if
//! the registering process exits. Never replace or repair an existing seal.

use std::fs::File;

use ito_ports::{
    files::FileIdentity,
    store::{ProfileId, StoreFailure},
};

use crate::{
    Result,
    object::Object,
    os::{
        self, OpenMode, ROOT_FORMAT, VolumeId, append_inode, check_empty, create_file,
        entry_exists, identity, open_file, sync_directory, sync_file, volume_id,
    },
    stamp,
};

pub(crate) const MARKER: &str = ".ito-owner";

pub(super) const INTERNAL: &str = ".ito";
#[cfg(unix)]
const DOWNLOADS: &[u8; ROOT_FORMAT.len()] = b"ito-save-v1";
#[cfg(windows)]
const DOWNLOADS: &[u8; ROOT_FORMAT.len()] = b"ito-save-win-v1";

// The prefix is only a hint. Check the entire record under registration
// and keep both original objects pinned before opening the database.
pub(super) fn inspect(root: &File) -> Result<(ProfileId, bool)> {
    let mut seal = open_file(root, MARKER, OpenMode::Read)?;
    let mut bytes = [0; ROOT_FORMAT.len() + 8];
    os::read_record(&mut seal, &mut bytes)?;
    let (kind, number) = bytes.split_at(ROOT_FORMAT.len());
    if kind != DOWNLOADS && kind != ROOT_FORMAT {
        return Err(StoreFailure::Unauthorized);
    }
    let number = number.try_into().map_err(|_| StoreFailure::Unauthorized)?;
    let profile = ProfileId::new(u64::from_be_bytes(number)).ok_or(StoreFailure::Unauthorized)?;
    Ok((profile, kind == DOWNLOADS))
}

pub(super) fn internal(root: &File, token: FileIdentity) -> Result<File> {
    let directory = os::directory(root, INTERNAL.as_ref())?;
    os::check_private(&directory, identity(root)?.device())?;
    stamp::Stamp::container(token, INTERNAL).verify(&directory)?;
    Ok(directory)
}

// Under the registration lock, no seal can mean either an unused root
// or a partial one. Only the former is eligible for a first write.
pub(super) fn registered(root: &File) -> Result<bool> {
    os::check_stamp_absent(root, os::StampKind::Artifact)?;
    if entry_exists(root, MARKER)? {
        return Ok(true);
    }
    check_empty(root)?;
    os::check_stamp_absent(root, os::StampKind::Root)?;
    Ok(false)
}

pub(super) fn register(root: &File, profile: ProfileId, downloads: bool) -> Result<()> {
    if registered(root)? {
        return Ok(());
    }
    // A volume that cannot be identified must remain eligible for a later
    // registration after the platform issue is resolved.
    let volume = volume_id(root)?;
    let mut seal = if downloads {
        os::create_hidden_file(root, MARKER)?
    } else {
        create_file(root, MARKER)?
    };
    stamp::mark_root(root)?;
    if downloads {
        let directory = os::create_hidden_directory(root, INTERNAL)?;
        stamp::Stamp::container(stamp::root_token(root)?, INTERNAL).install(&directory)?;
        sync_directory(&directory)?;
    }
    let bytes = content(
        identity(root)?,
        &seal,
        profile,
        stamp::root_token(root)?,
        volume,
        downloads,
    )?;
    os::write_record(&mut seal, &bytes)?;
    sync_file(&seal)?;
    sync_directory(root)
}

fn content(
    root: Object,
    seal: &File,
    profile: ProfileId,
    token: FileIdentity,
    volume: VolumeId,
    downloads: bool,
) -> Result<Vec<u8>> {
    let mut bytes = if downloads {
        DOWNLOADS.to_vec()
    } else {
        ROOT_FORMAT.to_vec()
    };
    bytes.extend(profile.get().to_be_bytes());
    bytes.extend(volume.uuid());
    if let Some(tree) = volume.subvolume() {
        bytes.extend(tree.get().to_be_bytes());
    }
    bytes.extend(token.get().to_be_bytes());
    append_inode(&mut bytes, root)?;
    append_inode(&mut bytes, identity(seal)?)?;
    Ok(bytes)
}

// The mount is re-identified every time: its UUID and its ownership flags
// are properties of the mount, not of the pinned descriptor.
pub(super) fn verify(
    root: &File,
    object: Object,
    profile: ProfileId,
    token: FileIdentity,
    downloads: bool,
) -> Result<File> {
    let mut seal = open_file(root, MARKER, OpenMode::Read)?;
    if stamp::root_token(root)? != token {
        return Err(StoreFailure::Unauthorized);
    }
    let expected = content(object, &seal, profile, token, volume_id(root)?, downloads)?;
    let mut actual = vec![0; expected.len()];
    os::read_record(&mut seal, &mut actual)?;
    let length = os::record_length(&seal)?;
    if expected != actual || u64::try_from(expected.len()) != Ok(length) {
        return Err(StoreFailure::Unauthorized);
    }
    Ok(seal)
}
