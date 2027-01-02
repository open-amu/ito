//! Restore can identify original containers only under a verified internal
//! root. Unknown children and surviving group leases rule out a full survey.

use super::*;
use std::collections::BTreeSet;

impl Root {
    /// Check a complete inventory from an independently settled profile.
    /// Hold one exclusive group lease at a time to verify each lock record
    /// and stamped directory. This does not confer ongoing custody.
    /// Inspect at most two entries per group and one overflow entry.
    pub fn check_containers<'a>(&self, groups: impl Iterator<Item = &'a Manifest>) -> Result<bool> {
        self.anchor.downloads()?;
        let root = self.anchor.verified_root()?;
        let mut expected = BTreeSet::new();
        for group in groups {
            if expected.len() >= 4096 {
                return Err(StoreFailure::OutOfRange);
            }
            let name = group.name();
            if !expected.insert(format!(".ito-lease-{name}")) {
                return Ok(false);
            }
            let _lease = self.drain(group)?;
            let directory = os::directory(root, name.as_ref())?;
            check_private(&directory, identity(root)?.device())?;
            stamp::Stamp::container(group.root, &name).verify(&directory)?;
            expected.insert(name);
        }
        let mut unknown = false;
        let limit = expected
            .len()
            .checked_add(1)
            .ok_or(StoreFailure::OutOfRange)?;
        os::entries(root, limit, |entry, _| {
            unknown = !entry.to_str().is_some_and(|name| expected.remove(name));
            Ok(unknown)
        })?;
        self.anchor.verified_root()?;
        Ok(!unknown && expected.is_empty())
    }
}
