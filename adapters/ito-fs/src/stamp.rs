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
use sha2::{Digest, Sha256};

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
    #[cfg(windows)]
    pub(super) fn discard(token: FileIdentity) -> Self {
        Self(format!("discard/{:032x}", token.get()))
    }

    // The destination and parent are opaque digests. A copied attribute
    // still has to match the physical file number in the ordinary binding.
    pub(super) fn export(
        destination: [u8; 32],
        parent: [u8; 32],
        proof: &ito_ports::export::ExportProof,
    ) -> Self {
        let digest = Sha256::new()
            .chain_update(destination)
            .chain_update(parent)
            .chain_update(proof.token.get().to_be_bytes())
            .chain_update(proof.length.to_be_bytes())
            .chain_update(proof.digest)
            .finalize();
        Self(format!("export/{digest:x}"))
    }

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

    pub(super) fn folder(root: FileIdentity, token: &str, parent: u128) -> Self {
        Self(format!("folder/{:032x}/{token}/{parent:032x}", root.get()))
    }

    // A logical directory may have acquired a suffix or a shorter name.
    // Never persist the spelling itself in the filesystem marker.
    pub(super) fn install_folder(&self, file: &File, component: &str) -> Result<()> {
        let mut bytes = self.bound(file)?;
        bytes.extend(Sha256::digest(component.as_bytes()));
        let token = issue()?;
        bytes.extend(token.get().to_be_bytes());
        create_stamp(file, StampKind::Artifact, &bytes)?;
        if self.verify_folder(file, Some(component))? != token {
            return Err(StoreFailure::Unauthorized);
        }
        Ok(())
    }

    // Opening a held member checks its own parent-bound stamp as well.
    // Allocation must also prove which subtree this directory represents.
    pub(super) fn verify_folder(
        &self,
        file: &File,
        component: Option<&str>,
    ) -> Result<FileIdentity> {
        let prefix = self.bound(file)?;
        let mut bytes = vec![
            0;
            prefix
                .len()
                .checked_add(32 + 16)
                .ok_or(StoreFailure::OutOfRange)?
        ];
        read_stamp(file, StampKind::Artifact, &mut bytes)?;
        let (observed, tail) = bytes.split_at(prefix.len());
        let (digest, token) = tail.split_at(32);
        if observed != prefix
            || component.is_some_and(|name| digest != &Sha256::digest(name.as_bytes())[..])
        {
            return Err(StoreFailure::Unauthorized);
        }
        let raw = token.try_into().map_err(|_| StoreFailure::Unauthorized)?;
        FileIdentity::new(u128::from_be_bytes(raw)).ok_or(StoreFailure::Unauthorized)
    }

    pub(super) fn saved(
        root: FileIdentity,
        token: &str,
        parent: u128,
        file_id: FileId,
        claim: FileIdentity,
        object: FileIdentity,
    ) -> Self {
        Self(format!(
            "saved/{:032x}/{token}/{parent:032x}/{}/{:032x}/{:032x}",
            root.get(),
            file_id.get(),
            claim.get(),
            object.get()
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
