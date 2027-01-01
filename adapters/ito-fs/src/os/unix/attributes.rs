//! Root ownership requires positive evidence that the attribute namespace
//! works. An unsupported query cannot certify a fresh directory.

use std::fs::File;

use ito_ports::store::StoreFailure;
use rustix::{
    fs::{XattrFlags, fgetxattr, fgetxattr_query, fsetxattr},
    io::Errno,
};

use super::{StampKind, failure};
use crate::Result;

#[cfg(test)]
mod tests;

#[cfg(any(target_os = "linux", target_os = "android"))]
const ABSENT: Errno = Errno::NODATA;
#[cfg(any(target_os = "macos", target_os = "ios"))]
const ABSENT: Errno = Errno::NOATTR;

pub(super) fn attribute(kind: StampKind) -> &'static str {
    match kind {
        StampKind::Root => "user.ito.root.v1",
        StampKind::Artifact => "user.ito.artifact.v1",
    }
}

pub(crate) fn check_stamp_absent(file: &File, kind: StampKind) -> Result<()> {
    check_probe(fgetxattr_query(file, attribute(kind)))
}

fn check_probe(result: rustix::io::Result<usize>) -> Result<()> {
    match result {
        Err(ABSENT) => Ok(()),
        Ok(_) => Err(StoreFailure::Unauthorized),
        Err(error) => Err(failure(error)),
    }
}

pub(crate) fn create_stamp(file: &File, kind: StampKind, bytes: &[u8]) -> Result<()> {
    fsetxattr(file, attribute(kind), bytes, XattrFlags::CREATE).map_err(failure)
}

pub(crate) fn read_stamp(file: &File, kind: StampKind, bytes: &mut [u8]) -> Result<()> {
    let length = fgetxattr(file, attribute(kind), &mut *bytes).map_err(stamp_error)?;
    if length != bytes.len() {
        return Err(StoreFailure::Unauthorized);
    }
    Ok(())
}

// A missing or oversized attribute cannot match the expected stamp.
// An unreadable attribute proves neither mismatch nor absence.
fn stamp_error(error: Errno) -> StoreFailure {
    match error {
        ABSENT | Errno::RANGE => StoreFailure::Unauthorized,
        _ => match failure(error) {
            StoreFailure::Unauthorized => StoreFailure::Unavailable,
            failure => failure,
        },
    }
}
