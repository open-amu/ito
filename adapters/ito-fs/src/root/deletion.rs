//! One exclusive drain must cover both the source and its private sibling.
//! Reopen and recheck both before every operation, including after a restart.

mod names;

use super::{Anchor, Drain, Manifest, Root, StoreFailure};
use crate::{Result, os, stamp::Stamp};
use ito_ports::deletion::{DeletionFiles, DeletionLocation, DeletionMember};
use std::fs::File;

// Two pinned directories and at most one pinned item per inspection. A
// change opens a second view before the syscall. Dropping either view
// releases its pins and never retries or removes anything.
struct Sites {
    parent: File,
    original: Option<String>,
    container: File,
    isolated: String,
    stamp: Stamp,
    inode: Option<u128>,
}

impl Sites {
    fn location(&self) -> Result<DeletionLocation> {
        use DeletionLocation::*;
        match (
            self.original.is_some(),
            names::present(&self.container, &self.isolated, self.inode)?,
        ) {
            (true, false) => Ok(Original),
            (false, true) => Ok(Isolated),
            (false, false) => Ok(Absent),
            (true, true) => Ok(Conflict),
        }
    }

    fn path(&self, location: DeletionLocation) -> Result<(&File, &str)> {
        match location {
            DeletionLocation::Original => Ok((
                &self.parent,
                self.original
                    .as_deref()
                    .ok_or(StoreFailure::RequestConflict)?,
            )),
            DeletionLocation::Isolated => Ok((&self.container, &self.isolated)),
            _ => Err(StoreFailure::RequestConflict),
        }
    }

    fn verify(&self, file: &File) -> Result<()> {
        let object = os::identity(file)?;
        if self.inode.is_some_and(|inode| inode != object.inode()) {
            return Err(StoreFailure::Unauthorized);
        }
        os::check_private(file, os::identity(&self.container)?.device())?;
        self.stamp.verify(file)
    }

    fn sync(&self) -> Result<()> {
        os::sync_directory(&self.container)?;
        if os::identity(&self.container)? != os::identity(&self.parent)? {
            os::sync_directory(&self.parent)?;
        }
        Ok(())
    }

    fn recheck(&self, anchor: &Anchor, base: &Manifest, member: &DeletionMember) -> Result<Self> {
        let fresh = Self::resolve(anchor, base, member)?;
        os::check_identity(&fresh.parent, os::identity(&self.parent)?)?;
        os::check_identity(&fresh.container, os::identity(&self.container)?)?;
        Ok(fresh)
    }

    fn inspect(&self) -> Result<DeletionLocation> {
        let location = self.location()?;
        match location {
            DeletionLocation::Original | DeletionLocation::Isolated => {
                let (parent, name) = self.path(location)?;
                self.verify(&os::open_file(parent, name, os::OpenMode::Audit)?)?;
            }
            DeletionLocation::Absent | DeletionLocation::Conflict => {}
        }
        Ok(location)
    }
}

impl Root {
    fn change(
        &self,
        drain: &Drain,
        base: &Manifest,
        member: &DeletionMember,
        expected: DeletionLocation,
    ) -> Result<(Sites, File)> {
        drain.check(&self.anchor, base)?;
        let sites = Sites::resolve(&self.anchor, base, member)?;
        if sites.location()? != expected {
            return Err(StoreFailure::RequestConflict);
        }
        let (parent, name) = sites.path(expected)?;
        let file = os::publish::open(parent, name)?;
        sites.verify(&file)?;
        let fresh = sites.recheck(&self.anchor, base, member)?;
        if fresh.location()? != expected || fresh.original != sites.original {
            return Err(StoreFailure::RequestConflict);
        }
        drain.check(&self.anchor, base)?;
        fresh.verify(&file)?;
        Ok((fresh, file))
    }

    fn after_change(
        &self,
        drain: &Drain,
        base: &Manifest,
        member: &DeletionMember,
        sites: Sites,
    ) -> Result<DeletionLocation> {
        sites.sync()?;
        let location = sites.recheck(&self.anchor, base, member)?.inspect()?;
        drain.check(&self.anchor, base)?;
        Ok(location)
    }
}

impl DeletionFiles for Root {
    fn deletion_location(
        &self,
        drain: &Drain,
        base: &Manifest,
        member: &DeletionMember,
    ) -> Result<DeletionLocation> {
        drain.check(&self.anchor, base)?;
        let result = Sites::resolve(&self.anchor, base, member).and_then(|sites| {
            // A previous call may have lost a reply before the flush.
            // Absence matters only after both names have been checked again.
            if sites.original.is_none() {
                self.after_change(drain, base, member, sites)
            } else {
                sites.inspect()
            }
        });
        drain.check(&self.anchor, base)?;
        match result {
            Err(StoreFailure::Unauthorized) => Ok(DeletionLocation::Conflict),
            result => result,
        }
    }

    fn isolate(&self, drain: &Drain, base: &Manifest, member: &DeletionMember) -> Result<()> {
        let (sites, file) = self.change(drain, base, member, DeletionLocation::Original)?;
        let (parent, name) = sites.path(DeletionLocation::Original)?;
        os::publish::rename(&file, parent, name, &sites.container, &sites.isolated)?;
        sites
            .verify(&file)
            .map_err(|_| StoreFailure::OutcomeUnknown)?;
        drop(file);
        match self.after_change(drain, base, member, sites) {
            Ok(DeletionLocation::Isolated) => Ok(()),
            _ => Err(StoreFailure::OutcomeUnknown),
        }
    }

    fn erase(&self, drain: &Drain, base: &Manifest, member: &DeletionMember) -> Result<()> {
        let (sites, file) = self.change(drain, base, member, DeletionLocation::Isolated)?;
        os::publish::erase(&file, &sites.container, &sites.isolated)?;
        drop(file);
        match self.after_change(drain, base, member, sites) {
            Ok(DeletionLocation::Absent) => Ok(()),
            _ => Err(StoreFailure::OutcomeUnknown),
        }
    }
}
