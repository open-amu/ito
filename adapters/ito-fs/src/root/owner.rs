//! A persistent seal binds an initially empty root to one profile, even if
//! the registering process exits. Never replace or repair an existing seal.

use std::{
    fs::File,
    io::{Read, Write},
};

use ito_ports::store::{ProfileId, StoreFailure};
use rustix::fs::{Dir, OFlags};

use crate::{
    Result,
    object::{check_identity, create_file, entry_exists, failure, identity, open_file, sync},
};

pub(super) const MARKER: &str = ".ito-owner";

pub(super) fn register(root: &File, profile: ProfileId) -> Result<()> {
    if entry_exists(root, MARKER)? {
        return Ok(());
    }
    for entry in Dir::read_from(root).map_err(failure)? {
        if !matches!(entry.map_err(failure)?.file_name().to_bytes(), b"." | b"..") {
            return Err(StoreFailure::Unauthorized);
        }
    }
    let mut seal = create_file(root, MARKER)?;
    let bytes = content(root, &seal, profile)?;
    seal.write_all(&bytes)
        .map_err(|_| StoreFailure::OutcomeUnknown)?;
    sync(&seal)?;
    sync(root)
}

fn content(root: &File, seal: &File, profile: ProfileId) -> Result<Vec<u8>> {
    let object = identity(root)?;
    let mut bytes = b"ito-root-v1".to_vec();
    bytes.extend(profile.get().to_be_bytes());
    bytes.extend(object.device.to_be_bytes());
    bytes.extend(object.inode.to_be_bytes());
    bytes.extend(identity(seal)?.inode.to_be_bytes());
    Ok(bytes)
}

pub(super) fn verify(root: &File, profile: ProfileId) -> Result<File> {
    let mut seal = open_file(root, MARKER, OFlags::RDONLY)?;
    let expected = content(root, &seal, profile)?;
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

pub(super) fn recheck(root: &File, profile: ProfileId, pinned: &File) -> Result<()> {
    check_identity(&verify(root, profile)?, identity(pinned)?)
}
