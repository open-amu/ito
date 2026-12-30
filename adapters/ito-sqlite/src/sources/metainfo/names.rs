//! Creation owns the display names across writer changes. Never join
//! an old bitmap to a fresh selection or disclose names before authorization.

use crate::{Result, StoreError, authority, checkpoint, projection};
use ito_domain::{FileId, TaskId};
use ito_ports::{
    acceptance::Scope,
    files::MAX_SLOTS,
    sources::{FileListing, FileName, TaskTitle, TorrentNames},
};
use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};

mod titles;

pub(super) struct Digests {
    title: [u8; 32],
    files: [u8; 32],
}

impl Digests {
    // Compute before enqueueing the writer. Include slot gaps and empty
    // files, and frame the variable-length text independently of SQL.
    pub(super) fn new(names: &TorrentNames) -> Self {
        let mut files = Sha256::new();
        files.update([u8::from(names.multi_file())]);
        for file in names.files() {
            files.update(file.file_id.get().to_be_bytes());
            files.update(file.bytes.to_be_bytes());
            files.update((file.path.len() as u64).to_be_bytes());
            files.update(file.path.as_bytes());
        }
        Self {
            title: Sha256::digest(names.title().as_bytes()).into(),
            files: files.finalize().into(),
        }
    }
}

fn title(value: &str, digest: [u8; 32]) -> Result<TaskTitle> {
    if <[u8; 32]>::from(Sha256::digest(value.as_bytes())) != digest {
        return Err(StoreError::Corrupt);
    }
    TaskTitle::new(value).map_err(|_| StoreError::Corrupt)
}

pub(super) fn listing(
    db: &Connection,
    scope: Scope,
    task_id: TaskId,
) -> Result<Option<FileListing>> {
    authority::check(db, scope)?;
    if !authority::owns(db, scope, task_id)? {
        return Ok(None);
    }
    let task = projection::task(db, task_id)?.ok_or(StoreError::Corrupt)?;
    let (files, selected) = if task.is_released() {
        (Vec::new(), Default::default())
    } else {
        let Some(names) = load(db, task_id)? else {
            return Ok(None);
        };
        let progress = checkpoint::file_progress(db, scope.history(), &task)?;
        (names.into_files(), progress)
    };
    Ok(Some(FileListing {
        task,
        files,
        selected,
    }))
}

fn load(db: &Connection, task: TaskId) -> Result<Option<TorrentNames>> {
    let mut lookup = db.prepare_cached(
        "SELECT title,multi_file,file_count,title_digest,file_digest
           FROM task_titles WHERE task_id=?1",
    )?;
    let header = lookup
        .query_row([task.get()], |row| {
            let digests = Digests {
                title: row.get(3)?,
                files: row.get(4)?,
            };
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, digests))
        })
        .optional()?;
    let Some((title, multi, count, stored)) = header else {
        return Ok(None);
    };
    if !(1..=MAX_SLOTS).contains(&count) {
        return Err(StoreError::Corrupt);
    }
    let mut query = db.prepare_cached(
        "SELECT file_id,path,bytes FROM task_file_names WHERE task_id=?1 ORDER BY file_id",
    )?;
    let mut rows = query.query([task.get()])?;
    let mut files = Vec::with_capacity(count);
    while let Some(row) = rows.next()? {
        if files.len() == count {
            return Err(StoreError::Corrupt);
        }
        files.push(FileName {
            file_id: FileId::new(row.get(0)?).ok_or(StoreError::Corrupt)?,
            path: row.get(1)?,
            bytes: row.get(2)?,
        });
    }
    if files.len() != count {
        return Err(StoreError::Corrupt);
    }
    let names = TorrentNames::new(title, multi, files).map_err(|_| StoreError::Corrupt)?;
    let proof = Digests::new(&names);
    if proof.title != stored.title || proof.files != stored.files {
        return Err(StoreError::Corrupt);
    }
    Ok(Some(names))
}

pub(super) fn insert(
    db: &Connection,
    task: TaskId,
    names: &TorrentNames,
    proof: &Digests,
) -> Result<()> {
    let mut query = db.prepare_cached(
        "INSERT INTO task_file_names(task_id,file_id,path,bytes) VALUES(?1,?2,?3,?4)",
    )?;
    for file in names.files() {
        if query.execute(params![
            task.get(),
            file.file_id.get(),
            file.path,
            file.bytes
        ])? != 1
        {
            return Err(StoreError::Corrupt);
        }
    }
    if db.execute(
        "INSERT INTO task_titles(task_id,title,multi_file,file_count,title_digest,file_digest) VALUES(?1,?2,?3,?4,?5,?6)",
        params![task.get(),names.title(),names.multi_file(),names.files().len(),proof.title,proof.files],
    )? != 1 {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}

pub(super) fn retire(db: &Connection, task: TaskId) -> Result<()> {
    let count: Option<usize> = db
        .query_row(
            "SELECT file_count FROM task_titles WHERE task_id=?1",
            [task.get()],
            |row| row.get(0),
        )
        .optional()?;
    if db.execute("DELETE FROM task_file_names WHERE task_id=?1", [task.get()])?
        != count.unwrap_or(0)
    {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}

pub(crate) fn validate_names(db: &Connection) -> Result<()> {
    let mut query = db.prepare(
        "SELECT n.task_id,n.title,t.released,m.origin,n.title_digest FROM task_titles n
         LEFT JOIN tasks t USING(task_id) LEFT JOIN task_metainfo m USING(task_id)",
    )?;
    let mut rows = query.query([])?;
    while let Some(row) = rows.next()? {
        let task_id = TaskId::new(row.get(0)?).ok_or(StoreError::Corrupt)?;
        if row.get::<_, Option<String>>(3)?.as_deref() != Some("admitted") {
            return Err(StoreError::Corrupt);
        }
        if row.get::<_, bool>(2)? {
            title(&row.get::<_, String>(1)?, row.get(4)?)?;
            if db
                .prepare_cached("SELECT 1 FROM task_file_names WHERE task_id=?1")?
                .exists([task_id.get()])?
            {
                return Err(StoreError::Corrupt);
            }
        } else if load(db, task_id)?.is_none() {
            return Err(StoreError::Corrupt);
        }
    }
    Ok(())
}
