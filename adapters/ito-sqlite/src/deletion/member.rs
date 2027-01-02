//! Compare each component independently without exporting the original
//! spelling to the queue. Bind every phase and revision to that exact object.

use crate::{Result, StoreError, columns};
use ito_domain::FileId;
use ito_ports::{
    deletion::{DeletionMember, DeletionPhase, DeletionRecord},
    files::{FileIdentity, MAX_DEPTH, Payload},
};
use rusqlite::Row;
use sha2::{Digest, Sha256};

pub(super) fn payload(item: &Payload) -> Result<DeletionMember> {
    let saved = item.saved.as_ref().ok_or(StoreError::RequestConflict)?;
    saved.check().map_err(|_| StoreError::RequestConflict)?;
    let claim = item.artifact.identity;
    if item.artifact != Payload::new(item.file_id, claim).artifact {
        return Err(StoreError::RequestConflict);
    }
    let mut components = saved
        .path
        .split('/')
        .map(|part| Sha256::digest(part.as_bytes()).into());
    let leaf = components.next_back().ok_or(StoreError::RequestConflict)?;
    Ok(DeletionMember::Payload {
        file: item.file_id,
        claim,
        identity: saved.identity,
        parent: saved.parent,
        inode: saved.inode,
        folders: components.collect(),
        leaf,
    })
}

fn identity(row: &Row<'_>, name: &str) -> Result<FileIdentity> {
    FileIdentity::new(u128::from_be_bytes(columns::fixed(row, name)?)).ok_or(StoreError::Corrupt)
}

pub(super) fn decode(row: &Row<'_>) -> Result<DeletionMember> {
    if let Some(index) = row.get::<_, Option<usize>>("ordinal")? {
        if index >= 2 || !matches!(row.get_ref("file_id")?, rusqlite::types::ValueRef::Null) {
            return Err(StoreError::Corrupt);
        }
        return Ok(DeletionMember::Internal { index });
    }
    let file = FileId::new(u64::from_be_bytes(columns::fixed(row, "file_id")?))
        .ok_or(StoreError::Corrupt)?;
    let claim = identity(row, "file_token")?;
    let parent = identity(row, "parent_token")?;
    let identity = identity(row, "object_token")?;
    let inode = columns::inode(row)?;
    let (folders, tail) = columns::bytes(row, "folders")?.as_chunks::<32>();
    if i64::try_from(file.get()).is_err()
        || (inode.is_none()
            && (identity != claim
                || state(row)? != DeletionPhase::Skipped
                || row.get::<_, usize>("revision")? != 1))
        || claim == parent
        || identity == parent
        || folders.len() >= MAX_DEPTH
        || !tail.is_empty()
    {
        return Err(StoreError::Corrupt);
    }
    Ok(DeletionMember::Payload {
        file,
        claim,
        identity,
        parent,
        inode,
        folders: folders.to_vec(),
        leaf: columns::fixed(row, "leaf")?,
    })
}

pub(super) fn initial(member: &DeletionMember) -> DeletionPhase {
    match member {
        DeletionMember::Payload { inode: None, .. } => DeletionPhase::Skipped,
        _ => DeletionPhase::Pending,
    }
}

pub(super) fn phase(value: DeletionPhase) -> &'static str {
    match value {
        DeletionPhase::Pending => "pending",
        DeletionPhase::Isolating => "isolating",
        DeletionPhase::Isolated => "isolated",
        DeletionPhase::Erasing => "erasing",
        DeletionPhase::Removed => "removed",
        DeletionPhase::Skipped => "skipped",
        DeletionPhase::Unknown => "unknown",
    }
}

pub(super) fn state(row: &Row<'_>) -> Result<DeletionPhase> {
    match row.get_ref("phase")?.as_str() {
        Ok("pending") => Ok(DeletionPhase::Pending),
        Ok("isolating") => Ok(DeletionPhase::Isolating),
        Ok("isolated") => Ok(DeletionPhase::Isolated),
        Ok("erasing") => Ok(DeletionPhase::Erasing),
        Ok("removed") => Ok(DeletionPhase::Removed),
        Ok("skipped") => Ok(DeletionPhase::Skipped),
        Ok("unknown") => Ok(DeletionPhase::Unknown),
        _ => Err(StoreError::Corrupt),
    }
}

pub(super) fn checksum(grant: [u8; 32], record: &DeletionRecord) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(b"ito/deletion-member/1");
    hash.update(grant);
    hash.update(record.number.get().to_be_bytes());
    hash.update(record.revision.to_be_bytes());
    hash.update(phase(record.phase));
    append(&mut hash, &record.member);
    hash.finalize().into()
}

pub(super) fn append(hash: &mut Sha256, item: &DeletionMember) {
    match item {
        DeletionMember::Payload {
            file,
            claim,
            identity,
            parent,
            inode,
            folders,
            leaf,
        } => {
            hash.update(b"payload");
            hash.update(file.get().to_be_bytes());
            hash.update(claim.get().to_be_bytes());
            hash.update(identity.get().to_be_bytes());
            hash.update(parent.get().to_be_bytes());
            hash.update(inode.map_or(0, core::num::NonZeroU128::get).to_be_bytes());
            hash.update(folders.as_flattened());
            hash.update(leaf);
        }
        DeletionMember::Internal { index } => {
            hash.update(b"internal");
            hash.update((*index as u64).to_be_bytes());
        }
    }
}
