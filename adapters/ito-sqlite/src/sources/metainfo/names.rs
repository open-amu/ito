//! Creation owns the display names across writer changes. Never join
//! an old bitmap to a fresh selection or disclose names before authorization.

use crate::{Result, StoreError, authority, checkpoint, projection, selection::saved};
use ito_domain::TaskId;
use ito_ports::{
    acceptance::Scope,
    sources::{FileListing, FileName, TorrentNames},
};
use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};

mod allocation;
mod titles;
pub use titles::TaskDetails;
mod verify;
pub(crate) use allocation::missing_names;
use verify::{load, scan, title};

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
            include(&mut files, file);
        }
        Self {
            title: Sha256::digest(names.title().as_bytes()).into(),
            files: files.finalize().into(),
        }
    }
}

fn include(files: &mut Sha256, file: &FileName) {
    files.update(file.file_id.get().to_be_bytes());
    files.update(file.bytes.to_be_bytes());
    files.update((file.path.len() as u64).to_be_bytes());
    files.update(file.path.as_bytes());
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
    let (files, selected, locations) = if task.is_released() {
        (Vec::new(), Default::default(), None)
    } else {
        let Some(names) = load(db, task_id)? else {
            return Ok(None);
        };
        let progress = checkpoint::file_progress(db, scope.history(), &task)?;
        let locations = saved::locations(db, &task)?;
        (names.into_files(), progress, locations)
    };
    Ok(Some(FileListing {
        task,
        files,
        selected,
        locations,
    }))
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
    for page in names.files().chunks(crate::member_pages::SIZE) {
        for file in page {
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
    saved::retire(db, task)?;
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
            title(row)?;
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
