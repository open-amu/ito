//! Synchronous Windows I/O can move the OS file pointer even with explicit
//! offsets. Only a sequential read advances the pin's logical cursor.

use std::{fs::File, io, os::windows::fs::FileExt};

use ito_ports::store::StoreFailure;

use super::{failure, verified_length};
use crate::{Result, container::Member, object::Object};

const CHUNK: usize = 1 << 30;

pub(crate) struct PinnedFile {
    file: File,
    cursor: u64,
}

pub(crate) fn pin_file(file: File, _member: Member) -> PinnedFile {
    PinnedFile { file, cursor: 0 }
}

pub(crate) fn pinned_length(pin: &PinnedFile, expected: Object) -> Result<u64> {
    verified_length(&pin.file, expected)
}

pub(crate) fn read(pin: &mut PinnedFile, bytes: &mut [u8]) -> io::Result<usize> {
    let length = bytes.len().min(CHUNK);
    let count = pin.file.seek_read(&mut bytes[..length], pin.cursor)?;
    pin.cursor += count as u64;
    Ok(count)
}

fn read_exact(file: &File, mut offset: u64, mut bytes: &mut [u8]) -> io::Result<()> {
    while !bytes.is_empty() {
        let length = bytes.len().min(CHUNK);
        let count = file.seek_read(&mut bytes[..length], offset)?;
        if count == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        offset += count as u64;
        bytes = &mut bytes[count..];
    }
    Ok(())
}

fn write_all(file: &File, mut offset: u64, mut bytes: &[u8]) -> io::Result<()> {
    while !bytes.is_empty() {
        let count = file.seek_write(&bytes[..bytes.len().min(CHUNK)], offset)?;
        if count == 0 {
            return Err(io::ErrorKind::WriteZero.into());
        }
        offset += count as u64;
        bytes = &bytes[count..];
    }
    Ok(())
}

pub(crate) fn append(pin: &mut PinnedFile, bytes: &[u8]) -> io::Result<()> {
    // Only FILE_APPEND_DATA handles reach this path. The kernel chooses EOF.
    write_all(&pin.file, 0, bytes)
}

pub(crate) fn read_at(pin: &PinnedFile, offset: u64, bytes: &mut [u8]) -> io::Result<()> {
    read_exact(&pin.file, offset, bytes)
}

pub(crate) fn write_at(pin: &PinnedFile, offset: u64, bytes: &[u8]) -> io::Result<()> {
    write_all(&pin.file, offset, bytes)
}

pub(crate) fn written(_pin: &mut PinnedFile, _offset: u64, _length: usize) -> Result<()> {
    // The writer schedules early flushes across all of its pins.
    Ok(())
}

pub(crate) fn sync_writer(pin: &mut PinnedFile) -> Result<()> {
    pin.file
        .sync_all()
        .map_err(|_| StoreFailure::OutcomeUnknown)
}

pub(crate) fn read_record(file: &mut File, bytes: &mut [u8]) -> Result<()> {
    read_exact(file, 0, bytes).map_err(|error| match error.kind() {
        io::ErrorKind::UnexpectedEof => StoreFailure::Unauthorized,
        _ => failure(error),
    })
}

pub(crate) fn write_record(file: &mut File, bytes: &[u8]) -> Result<()> {
    write_all(file, 0, bytes).map_err(|_| StoreFailure::OutcomeUnknown)
}

pub(crate) fn record_length(file: &File) -> Result<u64> {
    Ok(file.metadata().map_err(failure)?.len())
}
