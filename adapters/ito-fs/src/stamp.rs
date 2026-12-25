//! An inode number can be reused after unlink. Bind each fresh file to
//! the container, role and either its immutable base ordinal or stable file ID.

use std::fs::File;

use ito_ports::{
    files::{Artifact, FileId, FileIdentity, FileKind},
    store::StoreFailure,
};
use rustix::{
    fs::{XattrFlags, fgetxattr, fgetxattr_query, fsetxattr},
    io::Errno,
};

use crate::{
    Result,
    os::{INODE_BYTES, append_inode, failure, identity},
};

#[cfg(test)]
mod tests;

const ATTRIBUTE: &str = "user.ito.artifact.v1";

#[cfg(target_os = "linux")]
const ABSENT: Errno = Errno::NODATA;
#[cfg(target_os = "macos")]
const ABSENT: Errno = Errno::NOATTR;

pub(super) fn check_support(root: &File) -> Result<()> {
    check_probe(fgetxattr_query(root, ATTRIBUTE))
}

fn check_probe(result: rustix::io::Result<usize>) -> Result<()> {
    // Require positive evidence of an absent attribute before registering.
    // A root bearing an artifact stamp is never eligible for adoption.
    match result {
        Err(ABSENT) => Ok(()),
        Ok(_) => Err(StoreFailure::Unauthorized),
        Err(error) => Err(failure(error)),
    }
}

pub(super) fn issue() -> Result<FileIdentity> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|_| StoreFailure::Unavailable)?;
    FileIdentity::new(u128::from_be_bytes(bytes)).ok_or(StoreFailure::Unavailable)
}

const ROOT: &str = "user.ito.root.v1";

pub(super) fn mark_root(root: &File) -> Result<()> {
    fsetxattr(
        root,
        ROOT,
        &issue()?.get().to_be_bytes(),
        XattrFlags::CREATE,
    )
    .map_err(failure)
}

pub(super) fn root_token(root: &File) -> Result<FileIdentity> {
    let mut bytes = [0; 16];
    let length =
        fgetxattr(root, ROOT, bytes.as_mut_slice()).map_err(|_| StoreFailure::Unauthorized)?;
    if length != bytes.len() {
        return Err(StoreFailure::Unauthorized);
    }
    FileIdentity::new(u128::from_be_bytes(bytes)).ok_or(StoreFailure::Unauthorized)
}

pub(super) struct Stamp(String);

impl Stamp {
    pub(super) fn container(root: FileIdentity, name: &str) -> Self {
        Self(format!("container/{:032x}/{name}", root.get()))
    }

    pub(super) fn artifact(token: &str, total: usize, index: usize, artifact: &Artifact) -> Self {
        let target = &artifact.target;
        let kind = match target.kind {
            FileKind::Payload => "payload",
            FileKind::Boundary => "boundary",
            FileKind::Temporary => "temporary",
            FileKind::Control => "control",
            FileKind::Hidden => "hidden",
        };
        Self(format!(
            "{token}/{total}/{index}/{kind}/{:032x}/{}",
            artifact.identity.get(),
            target.path
        ))
    }

    // The set and its order can change. Persist only this payload's identity,
    // never the selection version or its temporary position in the set.
    pub(super) fn payload(token: &str, file_id: FileId, artifact: &Artifact) -> Self {
        Self(format!(
            "payload/{token}/{}/{:032x}/{}",
            file_id.get(),
            artifact.identity.get(),
            artifact.target.path
        ))
    }

    pub(super) fn bytes(&self) -> &[u8] {
        self.0.as_bytes()
    }

    // A copied stamp must also belong to this object. The inode is an
    // additional rejection check, never a source of authority on its own.
    fn bound(&self, file: &File) -> Result<Vec<u8>> {
        let mut bytes = Vec::with_capacity(self.bytes().len() + INODE_BYTES);
        append_inode(&mut bytes, identity(file)?)?;
        bytes.extend(self.bytes());
        Ok(bytes)
    }

    pub(super) fn install(&self, file: &File) -> Result<()> {
        fsetxattr(file, ATTRIBUTE, &self.bound(file)?, XattrFlags::CREATE).map_err(failure)?;
        self.verify(file)
    }

    pub(super) fn verify(&self, file: &File) -> Result<()> {
        let expected = self.bound(file)?;
        let mut bytes = vec![0; expected.len()];
        let length = fgetxattr(file, ATTRIBUTE, bytes.as_mut_slice())
            .map_err(|_| StoreFailure::Unauthorized)?;
        if length != bytes.len() || bytes != expected {
            return Err(StoreFailure::Unauthorized);
        }
        Ok(())
    }
}
