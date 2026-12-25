//! An inode number can be reused after unlink. Bind each fresh file to
//! the container, role and either its immutable base ordinal or stable file ID.

use std::fs::File;

use crate::{
    Result,
    os::{INODE_BYTES, StampKind, append_inode, create_stamp, identity, read_stamp},
};
use ito_ports::{
    files::{Artifact, FileId, FileIdentity, FileKind},
    store::StoreFailure,
};

pub(super) fn issue() -> Result<FileIdentity> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|_| StoreFailure::Unavailable)?;
    FileIdentity::new(u128::from_be_bytes(bytes)).ok_or(StoreFailure::Unavailable)
}

pub(super) fn mark_root(root: &File) -> Result<()> {
    create_stamp(root, StampKind::Root, &issue()?.get().to_be_bytes())
}

pub(super) fn root_token(root: &File) -> Result<FileIdentity> {
    let mut bytes = [0; 16];
    read_stamp(root, StampKind::Root, &mut bytes)?;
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
        create_stamp(file, StampKind::Artifact, &self.bound(file)?)?;
        self.verify(file)
    }

    pub(super) fn verify(&self, file: &File) -> Result<()> {
        let expected = self.bound(file)?;
        let mut bytes = vec![0; expected.len()];
        read_stamp(file, StampKind::Artifact, &mut bytes)?;
        if bytes != expected {
            return Err(StoreFailure::Unauthorized);
        }
        Ok(())
    }
}
