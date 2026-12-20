//! An inode number can be reused after unlink. Bind each fresh file to
//! the random container, its exact role and its ordinal in the complete group.

use std::fs::File;

use ito_ports::{
    files::{FileKind, Target},
    store::StoreFailure,
};
use rustix::{
    fs::{XattrFlags, fgetxattr, fgetxattr_query, fsetxattr},
    io::Errno,
};

use crate::{Result, object::failure};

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

pub(super) struct Stamp(String);

impl Stamp {
    pub(super) fn new(token: &str, total: usize, index: usize, target: &Target) -> Self {
        let kind = match target.kind {
            FileKind::Payload => "payload",
            FileKind::Boundary => "boundary",
            FileKind::Temporary => "temporary",
            FileKind::Control => "control",
            FileKind::Hidden => "hidden",
        };
        Self(format!("{token}/{total}/{index}/{kind}/{}", target.path))
    }

    pub(super) fn install(&self, file: &File) -> Result<()> {
        fsetxattr(file, ATTRIBUTE, self.0.as_bytes(), XattrFlags::CREATE).map_err(failure)?;
        self.verify(file)
    }

    pub(super) fn verify(&self, file: &File) -> Result<()> {
        let mut bytes = vec![0; self.0.len()];
        let length = fgetxattr(file, ATTRIBUTE, bytes.as_mut_slice())
            .map_err(|_| StoreFailure::Unauthorized)?;
        if length != bytes.len() || bytes != self.0.as_bytes() {
            return Err(StoreFailure::Unauthorized);
        }
        Ok(())
    }
}
