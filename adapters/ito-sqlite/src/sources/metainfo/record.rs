//! Digest the exact bounded bytes outside the writer transaction. A replay
//! compares only the original content identity and keeps the first envelope.

use crate::{Result, StoreError};
use ito_domain::TaskId;
use ito_ports::sources::{ContentId, MetainfoBytes, MetainfoStatus};
use rusqlite::{Connection, Row, params, types::ValueRef};
use sha2::{Digest, Sha256};

pub(crate) struct Record {
    metainfo: MetainfoBytes,
    digest: [u8; 32],
    names: Option<super::names::Digests>,
}

impl Record {
    pub(crate) fn new(metainfo: MetainfoBytes) -> Self {
        Self {
            digest: Self::digest_of(&metainfo),
            names: metainfo.names().map(super::names::Digests::new),
            metainfo,
        }
    }

    pub(crate) fn digest_of(input: &MetainfoBytes) -> [u8; 32] {
        Sha256::digest(input.bytes()).into()
    }

    pub(crate) fn digest(&self) -> [u8; 32] {
        self.digest
    }

    pub(crate) fn matches(&self, proposed: &MetainfoBytes) -> bool {
        self.metainfo == *proposed
    }

    pub(crate) fn content_id(&self) -> ContentId {
        self.metainfo.content_id()
    }

    pub(super) fn verify(self) -> Result<MetainfoBytes> {
        if <[u8; 32]>::from(Sha256::digest(self.metainfo.bytes())) != self.digest {
            return Err(StoreError::Corrupt);
        }
        Ok(self.metainfo)
    }

    pub(super) fn supply(&self, db: &Connection, task: TaskId) -> Result<()> {
        self.write(
            db,
            task,
            "UPDATE task_metainfo SET origin='supplied',v1=?2,v2=?3,digest=?4,envelope=?5
             WHERE task_id=?1 AND origin='legacy'",
        )
    }

    fn write(&self, db: &Connection, task: TaskId, sql: &str) -> Result<()> {
        let (v1, v2) = match self.content_id() {
            ContentId::V1(v1) => (Some(v1), None),
            ContentId::V2(v2) => (None, Some(v2)),
            ContentId::Hybrid { v1, v2 } => (Some(v1), Some(v2)),
        };
        if db.execute(
            sql,
            params![task.get(), v1, v2, self.digest, self.metainfo.bytes()],
        )? != 1
        {
            return Err(StoreError::Corrupt);
        }
        Ok(())
    }
}

pub(crate) fn insert(db: &Connection, task: TaskId, record: Option<&Record>) -> Result<()> {
    if let Some(record) = record {
        record.write(
            db,
            task,
            "INSERT INTO task_metainfo(task_id,origin,v1,v2,digest,envelope)
             VALUES(?1,'admitted',?2,?3,?4,?5)",
        )?;
        if let Some(names) = record.metainfo.names() {
            super::names::insert(
                db,
                task,
                names,
                record.names.as_ref().ok_or(StoreError::Corrupt)?,
            )?;
        }
        return Ok(());
    }
    if db.execute(
        "INSERT INTO task_metainfo(task_id,origin) VALUES(?1,'absent')",
        [task.get()],
    )? != 1
    {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}

fn digest<const N: usize>(row: &Row<'_>, column: &str) -> Result<Option<[u8; N]>> {
    match row.get_ref(column)? {
        ValueRef::Null => Ok(None),
        ValueRef::Blob(bytes) => bytes.try_into().map(Some).map_err(|_| StoreError::Corrupt),
        _ => Err(StoreError::Corrupt),
    }
}

pub(super) fn status(row: &Row<'_>) -> Result<MetainfoStatus> {
    if !row.get::<_, bool>("complete")? {
        return Err(StoreError::Corrupt);
    }
    let content_id = match (digest(row, "v1")?, digest(row, "v2")?) {
        (Some(v1), Some(v2)) => Some(ContentId::Hybrid { v1, v2 }),
        (Some(v1), None) => Some(ContentId::V1(v1)),
        (None, Some(v2)) => Some(ContentId::V2(v2)),
        (None, None) => None,
    };
    let origin = row
        .get_ref("origin")?
        .as_str()
        .map_err(|_| StoreError::Corrupt)?;
    match (origin, content_id, digest::<32>(row, "digest")?) {
        ("absent", None, None) => Ok(MetainfoStatus::Absent),
        ("legacy", None, None) => Ok(MetainfoStatus::Legacy),
        ("admitted", Some(content_id), Some(_)) => Ok(MetainfoStatus::Admitted(content_id)),
        ("supplied", Some(content_id), Some(_)) => Ok(MetainfoStatus::Supplied(content_id)),
        _ => Err(StoreError::Corrupt),
    }
}

pub(super) fn load(db: &Connection, task: TaskId) -> Result<Option<Record>> {
    let mut query = db.prepare_cached(
        "SELECT i.*,m.envelope FROM metainfo_inventory i
         LEFT JOIN task_metainfo m USING(task_id) WHERE i.task_id=?1",
    )?;
    let mut rows = query.query([task.get()])?;
    let Some(row) = rows.next()? else {
        return Ok(None);
    };
    let content_id = match status(row)? {
        MetainfoStatus::Absent | MetainfoStatus::Legacy => return Ok(None),
        MetainfoStatus::Admitted(content_id) | MetainfoStatus::Supplied(content_id) => content_id,
    };
    if row.get::<_, bool>("released")? {
        return Ok(None);
    }
    let bytes = row
        .get_ref("envelope")?
        .as_blob()
        .map_err(|_| StoreError::Corrupt)?;
    Ok(Some(Record {
        names: None,
        digest: digest(row, "digest")?.ok_or(StoreError::Corrupt)?,
        metainfo: MetainfoBytes::new(bytes, content_id).map_err(|_| StoreError::Corrupt)?,
    }))
}
