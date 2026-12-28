//! A pin keeps the same open file and cursor for its whole lifetime.
//! Only explicit positional writes participate in Darwin writeback batching.

use std::{
    fs::File,
    io::{self, Read, Write},
    os::unix::fs::{FileExt, MetadataExt},
};

use ito_ports::store::StoreFailure;

use super::verified_length;
use crate::{Result, container::Member, object::Object};

#[cfg(any(target_os = "macos", test))]
mod writeback;

// The pin owns one descriptor and its shared lock. Dropping it releases
// both, without requesting writeback or reporting a successful sync.
pub(crate) struct PinnedFile {
    file: File,
    #[cfg(target_os = "macos")]
    writeback: writeback::Writeback,
}

impl PinnedFile {
    pub(crate) fn unlinked(&self) -> Result<bool> {
        let metadata = self
            .file
            .metadata()
            .map_err(|_| StoreFailure::Unavailable)?;
        Ok(metadata.nlink() == 0)
    }
}

pub(crate) fn pin_file(file: File, _member: Member) -> PinnedFile {
    PinnedFile {
        file,
        #[cfg(target_os = "macos")]
        writeback: writeback::Writeback::new(_member),
    }
}

pub(crate) fn pinned_length(pin: &PinnedFile, expected: Object) -> Result<u64> {
    verified_length(&pin.file, expected)
}

pub(crate) fn read(pin: &mut PinnedFile, bytes: &mut [u8]) -> io::Result<usize> {
    pin.file.read(bytes)
}

pub(crate) fn append(pin: &mut PinnedFile, bytes: &[u8]) -> io::Result<()> {
    pin.file.write_all(bytes)
}

pub(crate) fn read_at(pin: &PinnedFile, offset: u64, bytes: &mut [u8]) -> io::Result<()> {
    pin.file.read_exact_at(bytes, offset)
}

pub(crate) fn write_at(pin: &PinnedFile, offset: u64, bytes: &[u8]) -> io::Result<()> {
    pin.file.write_all_at(bytes, offset)
}

pub(crate) fn written(_pin: &mut PinnedFile, _offset: u64, _length: usize) -> Result<()> {
    #[cfg(target_os = "macos")]
    _pin.writeback.written(_offset, _length, || {
        ito_volume_sys::request_writeback(&_pin.file)
    })?;
    Ok(())
}

pub(crate) fn sync_writer(pin: &mut PinnedFile) -> Result<()> {
    pin.file
        .sync_all()
        .map_err(|_| StoreFailure::OutcomeUnknown)?;
    #[cfg(target_os = "macos")]
    pin.writeback.synced();
    Ok(())
}

// Each record uses a fresh open, so its cursor always starts at zero.
pub(crate) fn read_record(file: &mut File, bytes: &mut [u8]) -> Result<()> {
    file.read_exact(bytes)
        .map_err(|_| StoreFailure::Unauthorized)
}

pub(crate) fn write_record(file: &mut File, bytes: &[u8]) -> Result<()> {
    file.write_all(bytes)
        .map_err(|_| StoreFailure::OutcomeUnknown)
}

pub(crate) fn record_length(file: &File) -> Result<u64> {
    Ok(file
        .metadata()
        .map_err(|_| StoreFailure::Unavailable)?
        .len())
}
