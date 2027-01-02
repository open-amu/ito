//! Copy a full display list or just the new reservations from one
//! bounded read. Verify the same complete proof before returning either.

use super::include;
use crate::{Result, StoreError, columns};
use ito_domain::{FileId, TaskId};
use ito_ports::sources::{FileName, TaskTitle, TorrentNames};
use rusqlite::{Connection, Row};
use sha2::{Digest, Sha256};

pub(super) fn title(row: &Row<'_>) -> Result<TaskTitle> {
    let value = row
        .get_ref("title")?
        .as_str()
        .map_err(|_| StoreError::Corrupt)?;
    let title = TaskTitle::new(value).map_err(|_| StoreError::Corrupt)?;
    if <[u8; 32]>::from(Sha256::digest(value.as_bytes()))
        != columns::fixed::<32>(row, "title_digest")?
    {
        return Err(StoreError::Corrupt);
    }
    Ok(title)
}

pub(super) fn load(db: &Connection, task: TaskId) -> Result<Option<TorrentNames>> {
    let mut files = Vec::new();
    let header = scan(db, task, |entry| {
        files.push(entry);
        Ok(())
    })?;
    let Some((title, multi)) = header else {
        return Ok(None);
    };
    TorrentNames::new(title, multi, files)
        .map(Some)
        .map_err(|_| StoreError::Corrupt)
}

// Selection retains only the requested subset while verifying the same
// full-list digest as an authorized listing.
pub(super) fn scan(
    db: &Connection,
    task: TaskId,
    mut accept: impl FnMut(FileName) -> Result<()>,
) -> Result<Option<(String, bool)>> {
    let mut lookup = db.prepare_cached(
        "SELECT title,multi_file,file_count,title_digest,file_digest
           FROM task_titles WHERE task_id=?1",
    )?;
    let mut headers = lookup.query([task.get()])?;
    let Some(header) = headers.next()? else {
        return Ok(None);
    };
    let name = title(header)?;
    let multi = columns::flag(header.get("multi_file")?)?;
    let count: usize = header.get("file_count")?;
    if count == 0 {
        return Err(StoreError::Corrupt);
    }
    let stored: [u8; 32] = columns::fixed(header, "file_digest")?;
    let mut hash = Sha256::new();
    hash.update([u8::from(multi)]);
    let mut left = count;
    crate::member_pages::scan(
        db,
        "SELECT file_id,path,bytes FROM task_file_names WHERE task_id=?1 AND file_id>?2 ORDER BY file_id LIMIT ?3",
        &[task.get()],
        |row| {
            left = left.checked_sub(1).ok_or(StoreError::Corrupt)?;
            let file = FileName {
                file_id: FileId::new(row.get(0)?).ok_or(StoreError::Corrupt)?,
                path: columns::path(row)?,
                bytes: row.get(2)?,
            };
            include(&mut hash, &file);
            let id = file.file_id.get();
            accept(file)?;
            Ok(id)
        },
    )?;
    if left != 0 || <[u8; 32]>::from(hash.finalize()) != stored {
        return Err(StoreError::Corrupt);
    }
    Ok(Some((name.to_string(), multi)))
}
