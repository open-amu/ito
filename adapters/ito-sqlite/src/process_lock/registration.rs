//! A managed open must account for claimed roots while the former owner
//! and database are still intact. Independent hosts own their own routing.

use crate::{RestoreInventory, Result, StoreError, authority, files};
use ito_ports::{
    files::FileIdentity,
    store::{History, ProfileId},
};
use rusqlite::Connection;

/// Which registrations the host holds through opening or replacement.
/// The store borrows only their tokens and never opens a physical group.
#[derive(Clone, Copy)]
pub enum Registration<'a> {
    /// An independent host supplies its own file checks. An optional
    /// profile identifier still rejects a different owner.
    Host(Option<ProfileId>),
    /// Check the complete set before activating a managed profile. On
    /// Unauthorized restore the omitted registration and retry.
    Downloads {
        /// Expected owner, if known.
        expected: Option<ProfileId>,
        /// Tokens from the registered directories, in any order.
        roots: &'a [FileIdentity],
    },
}

impl From<Option<ProfileId>> for Registration<'_> {
    fn from(expected: Option<ProfileId>) -> Self {
        Self::Host(expected)
    }
}

impl Registration<'_> {
    pub(crate) fn expected(self) -> Option<ProfileId> {
        match self {
            Self::Host(expected) | Self::Downloads { expected, .. } => expected,
        }
    }

    pub(crate) fn check_claimed_roots(self, db: &Connection, history: History) -> Result<()> {
        if let Self::Downloads { roots, .. } = self {
            let snapshot = db.unchecked_transaction()?;
            authority::check_history(&snapshot, history)?;
            files::check_claimed_roots(&snapshot, roots)?;
            snapshot.commit()?;
        }
        Ok(())
    }

    pub(crate) fn check_inventory(self, inventory: &RestoreInventory) -> Result<()> {
        if let Self::Downloads { roots, .. } = self
            && inventory
                .containers
                .iter()
                .any(|(_, group)| !roots.contains(&group.root))
        {
            return Err(StoreError::Unauthorized);
        }
        Ok(())
    }
}
