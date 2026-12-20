//! A missing row, a sparse index or an unclaimed member invalidates the
//! entire group. Released groups are readable only for receipt comparison.

use ito_domain::ExecutionId;
use ito_ports::files::{Artifact, FileIdentity, FileKind, Manifest, Target};
use rusqlite::{Connection, OptionalExtension, params};

use crate::{Result, StoreError};

fn encode(kind: FileKind) -> &'static str {
    match kind {
        FileKind::Payload => "payload",
        FileKind::Boundary => "boundary",
        FileKind::Temporary => "temporary",
        FileKind::Control => "control",
        FileKind::Hidden => "hidden",
    }
}

fn decode(kind: &str) -> Result<FileKind> {
    match kind {
        "payload" => Ok(FileKind::Payload),
        "boundary" => Ok(FileKind::Boundary),
        "temporary" => Ok(FileKind::Temporary),
        "control" => Ok(FileKind::Control),
        "hidden" => Ok(FileKind::Hidden),
        _ => Err(StoreError::Corrupt),
    }
}

pub(crate) fn insert(db: &Connection, execution: ExecutionId, manifest: &Manifest) -> Result<()> {
    manifest.check().map_err(|_| StoreError::InvalidPlan)?;
    db.execute(
        "INSERT INTO file_manifests(execution_id,root_device,root_inode,container_inode,token,file_count)
         VALUES(?1,?2,?3,?4,?5,?6)",
        params![execution.get(),manifest.root.device.to_be_bytes(),manifest.root.inode.to_be_bytes(),
        manifest.container.inode.to_be_bytes(),manifest.name,manifest.artifacts.len()]
    )?;
    let mut insert = db.prepare(
        "INSERT INTO artifacts(execution_id,ordinal,path,comparison_key,kind,device,inode)
                VALUES(?1,?2,?3,?4,?5,?6,?7)",
    )?;
    for (ordinal, file) in manifest.artifacts.iter().enumerate() {
        insert.execute(params![
            execution.get(),
            ordinal,
            file.target.path,
            file.key,
            encode(file.target.kind),
            file.identity.device.to_be_bytes(),
            file.identity.inode.to_be_bytes()
        ])?;
    }
    db.execute(
        "INSERT INTO file_claims(execution_id,ordinal,device,inode)
         SELECT execution_id,ordinal,device,inode FROM artifacts WHERE execution_id=?1",
        [execution.get()],
    )?;
    check_held(db, execution, manifest)
}

pub(super) fn load(db: &Connection, execution: ExecutionId) -> Result<Option<Manifest>> {
    let row = db
        .query_row(
            "SELECT root_device,root_inode,container_inode,token,file_count FROM file_manifests
         WHERE execution_id=?1",
            [execution.get()],
            |r| {
                let device = u64::from_be_bytes(r.get(0)?);
                let root = FileIdentity {
                    device,
                    inode: u64::from_be_bytes(r.get(1)?),
                };
                let container = FileIdentity {
                    device,
                    inode: u64::from_be_bytes(r.get(2)?),
                };
                Ok((root, container, r.get(3)?, r.get::<_, usize>(4)?))
            },
        )
        .optional()?;
    let Some((root, container, name, count)) = row else {
        return Ok(None);
    };
    let mut query = db.prepare(
        "SELECT ordinal,path,comparison_key,kind,device,inode
        FROM artifacts WHERE execution_id=?1 ORDER BY ordinal",
    )?;
    let mut rows = query.query([execution.get()])?;
    let mut artifacts = Vec::new();
    while let Some(row) = rows.next()? {
        if row.get::<_, usize>(0)? != artifacts.len() {
            return Err(StoreError::Corrupt);
        }
        artifacts.push(Artifact {
            target: Target {
                path: row.get(1)?,
                kind: decode(&row.get::<_, String>(3)?)?,
            },
            key: row.get(2)?,
            identity: FileIdentity {
                device: u64::from_be_bytes(row.get(4)?),
                inode: u64::from_be_bytes(row.get(5)?),
            },
        });
    }
    if artifacts.len() != count {
        return Err(StoreError::Corrupt);
    }
    let manifest = Manifest {
        root,
        container,
        name,
        artifacts,
    };
    manifest.check().map_err(|_| StoreError::Corrupt)?;
    Ok(Some(manifest))
}

pub(crate) fn check_held(
    db: &Connection,
    execution: ExecutionId,
    manifest: &Manifest,
) -> Result<()> {
    if load(db, execution)?.as_ref() != Some(manifest) {
        return Err(StoreError::InvalidPlan);
    }
    check_count(db, execution, manifest.artifacts.len())
}

pub(super) fn check_count(db: &Connection, execution: ExecutionId, expected: usize) -> Result<()> {
    let count: usize = db.query_row(
        "SELECT count(*) FROM file_claims JOIN artifacts USING(execution_id,ordinal,device,inode)
         WHERE execution_id=?1",
        [execution.get()],
        |r| r.get(0),
    )?;
    if count != expected {
        // Pinning is outside the transaction. A release may have committed
        // after the worker read its manifest while the retained files stayed
        // available. A partial claim on a live execution remains corruption.
        if count == 0
            && db
                .prepare(
                    "SELECT 1 FROM executions JOIN tasks USING(task_id)
             WHERE execution_id=?1 AND released=1",
                )?
                .exists([execution.get()])?
        {
            return Err(StoreError::StalePlan);
        }
        return Err(StoreError::Corrupt);
    }
    Ok(())
}
