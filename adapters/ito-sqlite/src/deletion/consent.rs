//! Only fixed-size evidence enters the writer. The transaction compares
//! every current allocation in file order before granting removal.

use super::member;
use crate::{Result, StoreError};
use ito_ports::{
    deletion::DeletionMember,
    files::{MAX_KEY_BYTES, MAX_PATH_BYTES, MAX_SLOTS, Payload},
};
use sha2::{Digest, Sha256};

#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub(crate) struct Consent {
    pub(super) count: usize,
    digest: [u8; 32],
}

impl Consent {
    pub(super) fn reviewed(files: &[Payload]) -> Result<Self> {
        if files.is_empty() {
            return Err(StoreError::InvalidPlan);
        }
        if files.len() > MAX_SLOTS {
            return Err(StoreError::OutOfRange);
        }
        let mut consent = Self::default();
        for item in files {
            if item.artifact.target.path.len() > MAX_PATH_BYTES
                || item.artifact.key.len() > MAX_KEY_BYTES
                || item
                    .saved
                    .as_ref()
                    .is_some_and(|s| s.path.len() > MAX_PATH_BYTES)
            {
                return Err(StoreError::OutOfRange);
            }
            consent.include(&member::payload(item)?);
        }
        Ok(consent)
    }

    pub(super) fn include(&mut self, item: &DeletionMember) {
        // One digest per member delimits each variable-length directory list.
        let mut hash = Sha256::new();
        hash.update(b"ito/deletion-review/1");
        hash.update(self.digest);
        member::append(&mut hash, item);
        self.digest = hash.finalize().into();
        self.count += 1;
    }
}
