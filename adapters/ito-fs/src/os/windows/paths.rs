//! Validate the original spelling before Path components can discard a dot.
//! Count the visible DOS path in UTF-16, including generated names.

use std::{
    ffi::OsStr,
    os::windows::ffi::OsStrExt,
    path::{Component, Path, Prefix},
};

use ito_ports::store::StoreFailure;

use crate::Result;

pub(super) const MAX_UNITS: usize = 259;
const MAX_DIRECTORIES: usize = 128;
const TOKEN: usize = 32;

pub(super) struct DrivePath<'a> {
    drive: u8,
    names: Vec<&'a OsStr>,
    units: usize,
}

impl<'a> DrivePath<'a> {
    pub(super) fn parse(path: &'a Path) -> Result<Self> {
        let mut components = path.components();
        let Some(Component::Prefix(prefix)) = components.next() else {
            return Err(StoreFailure::Unauthorized);
        };
        let (drive, skip) = match prefix.kind() {
            Prefix::Disk(drive) => (drive, 0),
            Prefix::VerbatimDisk(drive) => (drive, 4),
            _ => return Err(StoreFailure::Unauthorized),
        };
        if components.next() != Some(Component::RootDir) {
            return Err(StoreFailure::Unauthorized);
        }
        let raw = path
            .as_os_str()
            .encode_wide()
            .skip(skip)
            .take(MAX_UNITS + 1)
            .collect::<Vec<_>>();
        if raw.len() > MAX_UNITS {
            return Err(StoreFailure::OutOfRange);
        }
        if raw
            .split(|c| matches!(*c, 47 | 92))
            .any(|part| part == [46] || part == [46, 46])
        {
            return Err(StoreFailure::Unauthorized);
        }
        let mut names = Vec::new();
        let mut units = 2;
        for component in components {
            let Component::Normal(name) = component else {
                return Err(StoreFailure::Unauthorized);
            };
            let mut last = None;
            units += 1;
            for unit in name.encode_wide() {
                if matches!(unit, 0 | 47 | 58 | 92) {
                    return Err(StoreFailure::Unauthorized);
                }
                last = Some(unit);
                units += 1;
            }
            if matches!(last, None | Some(32 | 46)) {
                return Err(StoreFailure::Unauthorized);
            }
            names.push(name);
        }
        if names.is_empty() {
            return Err(StoreFailure::Unauthorized);
        }
        if names.len() > MAX_DIRECTORIES {
            return Err(StoreFailure::OutOfRange);
        }
        Ok(Self {
            drive,
            names,
            units,
        })
    }

    pub(super) fn drive(&self) -> u8 {
        self.drive
    }

    pub(super) fn names(&self) -> &[&'a OsStr] {
        &self.names
    }

    pub(super) fn with_child(&self, name: &str) -> Result<usize> {
        check_length(self.units + 1 + name.encode_utf16().count())?;
        Ok(self.units)
    }
}

pub(super) fn check_target(root_units: usize, path: &str) -> Result<()> {
    let artifact = 1 + TOKEN + 1 + path.encode_utf16().count();
    let lease = 1 + ".ito-lease-".len() + TOKEN;
    check_length(root_units + artifact.max(lease))
}

pub(super) fn check_length(units: usize) -> Result<()> {
    if units > MAX_UNITS {
        return Err(StoreFailure::OutOfRange);
    }
    Ok(())
}
