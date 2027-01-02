//! Only a verified physical reservation can associate a cleaned name with
//! an object. Later directory entries are observations, never new claims.

use crate::{sources::FileName, store::StoreFailure};
use alloc::{string::String, vec::Vec};

/// Untrusted relative spelling and durable native object number. The
/// original token, stamp, root and directory are all checked separately.
#[derive(Clone, Eq, PartialEq)]
pub struct SavedFile {
    /// The stamped original parent, including for an absent member.
    pub parent: super::FileIdentity,
    /// The current physical stamp. Replacing a missing member preserves
    /// its logical claim but issues a new physical token.
    pub identity: super::FileIdentity,
    /// The allocation spelling of this object under the user's output
    /// directory. Only an explicit replacement can change the reservation.
    pub path: String,
    /// None until the first empty, stamped object is durably confirmed.
    /// A number alone cannot confer authority or permit recreation.
    pub inode: Option<core::num::NonZeroU128>,
}

impl SavedFile {
    /// Check a candidate before allocation, without inventing an object number.
    pub fn check_path(path: &str) -> Result<(), StoreFailure> {
        if !super::portable(path)
            || path.split('/').any(|part| {
                let stem = part.split('.').next().unwrap_or_default().trim_end();
                stem.eq_ignore_ascii_case("COM0") || stem.eq_ignore_ascii_case("LPT0")
            })
        {
            return Err(StoreFailure::InvalidPlan);
        }
        Ok(())
    }

    /// Reject invalid observations before storage or a directory lookup.
    pub fn check(&self) -> Result<(), StoreFailure> {
        if self.parent == self.identity {
            return Err(StoreFailure::InvalidPlan);
        }
        Self::check_path(&self.path)
    }
}

/// The host provides the original names of the missing IDs in content order.
/// Every candidate still requires an exclusive creation and a fresh stamp.
#[derive(Clone, Eq, PartialEq)]
pub struct PayloadNames {
    /// Include the common title as the first directory for multi-file input.
    pub files: Vec<FileName>,
    /// Previously allocated top directory when extending a multi-file task.
    pub folder: Option<String>,
    /// Initial UTF-8 paths for volume-aware spelling comparisons.
    /// Renaming a member cannot free its original reservation for reuse.
    pub reserved: Vec<String>,
}

/// The durable association between a reserved path and the first physical
/// object created for it. Never perform file I/O in the store transaction.
pub trait MaterializationStore: Send + Sync {
    /// With no observation, read the reservation under the current claim.
    /// Otherwise confirm the object number once and return the committed
    /// value, including on replay. A different number stops the writer.
    /// The caller must verify the parent, stamp and links before the call
    /// and must not write data until it knows the committed number.
    fn materialize(
        &self,
        base: &super::Manifest,
        payload: &super::Payload,
        observed: Option<core::num::NonZeroU128>,
    ) -> Result<Option<core::num::NonZeroU128>, StoreFailure>;
}
