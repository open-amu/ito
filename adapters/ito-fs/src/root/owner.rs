//! A persistent seal binds an initially empty root to one profile, even if
//! the registering process exits. Never replace or repair an existing seal.

use std::{
    fs::File,
    io::{Read, Write},
};

use ito_ports::{
    files::FileIdentity,
    store::{ProfileId, StoreFailure},
};
use ito_volume_sys::VolumeId;

use crate::{
    Result,
    object::Object,
    os::{
        OpenMode, ROOT_FORMAT, append_inode, check_empty, create_file, entry_exists, identity,
        open_file, sync_directory, sync_file,
    },
    stamp,
};

pub(super) const MARKER: &str = ".ito-owner";

pub(super) fn register(root: &File, profile: ProfileId) -> Result<()> {
    if entry_exists(root, MARKER)? {
        return Ok(());
    }
    check_empty(root)?;
    // A volume that cannot be identified must remain eligible for a later
    // registration after the platform issue is resolved.
    let volume = volume_id(root)?;
    let mut seal = create_file(root, MARKER)?;
    stamp::mark_root(root)?;
    let bytes = content(
        identity(root)?,
        &seal,
        profile,
        stamp::root_token(root)?,
        volume,
    )?;
    seal.write_all(&bytes)
        .map_err(|_| StoreFailure::OutcomeUnknown)?;
    sync_file(&seal)?;
    sync_directory(root)
}

fn volume_id(root: &File) -> Result<VolumeId> {
    ito_volume_sys::volume_id(root).map_err(|_| StoreFailure::Unavailable)
}

fn content(
    root: Object,
    seal: &File,
    profile: ProfileId,
    token: FileIdentity,
    volume: VolumeId,
) -> Result<Vec<u8>> {
    let mut bytes = ROOT_FORMAT.to_vec();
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
) -> Result<File> {
    let mut seal = open_file(root, MARKER, OpenMode::Read)?;
    if stamp::root_token(root)? != token {
        return Err(StoreFailure::Unauthorized);
    }
    let expected = content(object, &seal, profile, token, volume_id(root)?)?;
    let mut actual = vec![0; expected.len()];
    seal.read_exact(&mut actual)
        .map_err(|_| StoreFailure::Unauthorized)?;
    let length = seal
        .metadata()
        .map_err(|_| StoreFailure::Unavailable)?
        .len();
    if expected != actual || u64::try_from(expected.len()) != Ok(length) {
        return Err(StoreFailure::Unauthorized);
    }
    Ok(seal)
}
