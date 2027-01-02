//! Preserve missing-column and I/O errors. Invalid stored values are
//! corruption, including paths outside the copy budget.

use crate::{Result, StoreError};
use ito_ports::files::MAX_PATH_BYTES;
use rusqlite::Row;

pub(super) fn path(row: &Row<'_>) -> Result<String> {
    let value = row
        .get_ref("path")?
        .as_str()
        .map_err(|_| StoreError::Corrupt)?;
    if !(1..=MAX_PATH_BYTES).contains(&value.len()) {
        return Err(StoreError::Corrupt);
    }
    Ok(value.to_owned())
}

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

pub(super) fn inode(row: &Row<'_>) -> Result<Option<core::num::NonZeroU128>> {
    if matches!(row.get_ref("inode")?, rusqlite::types::ValueRef::Null) {
        return Ok(None);
    }
    core::num::NonZeroU128::new(u128::from_be_bytes(fixed(row, "inode")?))
        .map(Some)
        .ok_or(StoreError::Corrupt)
}

pub(super) fn flag(value: i64) -> Result<bool> {
    match value {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(StoreError::Corrupt),
    }
}
