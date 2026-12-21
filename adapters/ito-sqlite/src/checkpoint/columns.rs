//! Preserve missing-column and I/O errors. Invalid stored values are
//! corruption so checkpoint readers can still inspect an intact predecessor.

use crate::{Result, StoreError};
use rusqlite::Row;

pub(super) fn bytes<'a>(row: &'a Row<'_>, name: &str) -> Result<&'a [u8]> {
    row.get_ref(name)?
        .as_blob()
        .map_err(|_| StoreError::Corrupt)
}

pub(super) fn fixed<const N: usize>(row: &Row<'_>, name: &str) -> Result<[u8; N]> {
    bytes(row, name)?
        .try_into()
        .map_err(|_| StoreError::Corrupt)
}

pub(super) fn flag(value: i64) -> Result<bool> {
    match value {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(StoreError::Corrupt),
    }
}
