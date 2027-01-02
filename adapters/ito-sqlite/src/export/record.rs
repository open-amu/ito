//! Source coordinates outlive both a writer handoff and the live file
//! inventory. Protect them and every publication fact with one checksum.

use super::Origin;
use crate::{Result, StoreError, columns, selection};
use ito_domain::{ControlVersion, ExecutionId, FileId, ManifestId, SelectionVersion, TaskId};
use ito_ports::{
    export::{ExportPhase, ExportProof, ExportRecord, ExportSource},
    files::FileIdentity,
    store::{History, ProfileId, StoreEpoch},
};
use rusqlite::{Connection, Row, params};
use sha2::{Digest, Sha256};

fn phase(value: ExportPhase) -> &'static str {
    match value {
        ExportPhase::Prepared => "prepared",
        ExportPhase::Publishing => "publishing",
        ExportPhase::Published => "published",
    }
}

fn checksum(record: &ExportRecord, origin: Origin) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(b"ito/export/1");
    hash.update(record.history.profile.get().to_be_bytes());
    hash.update(record.history.epoch.get().to_be_bytes());
    hash.update(record.source.task.get().to_be_bytes());
    hash.update(record.source.control_version.get().to_be_bytes());
    hash.update(origin.execution.get().to_be_bytes());
    hash.update(origin.version.get().to_be_bytes());
    hash.update(record.source.file.get().to_be_bytes());
    hash.update(record.source.identity.get().to_be_bytes());
    hash.update(record.destination);
    hash.update(record.parent);
    hash.update(record.proof.token.get().to_be_bytes());
    hash.update(record.proof.inode.to_be_bytes());
    hash.update(record.proof.length.to_be_bytes());
    hash.update(record.proof.digest);
    hash.update(phase(record.phase));
    hash.finalize().into()
}

pub(super) fn insert(db: &Connection, record: &ExportRecord, origin: Origin) -> Result<()> {
    let changed = db
        .prepare_cached(
            "INSERT INTO exports(task_id,destination,parent,store_epoch,control_version,
                             execution_id,selection_version,file_id,source_token,token,
                             inode,bytes,digest,phase,checksum)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)",
        )?
        .execute(params![
            record.source.task.get(),
            record.destination,
            record.parent,
            record.history.epoch.get(),
            record.source.control_version.get(),
            origin.execution.get(),
            origin.version.get(),
            record.source.file.get().to_be_bytes(),
            record.source.identity.get().to_be_bytes(),
            record.proof.token.get().to_be_bytes(),
            record.proof.inode.to_be_bytes(),
            record.proof.length,
            record.proof.digest,
            phase(record.phase),
            checksum(record, origin),
        ])?;
    if changed != 1 {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}

pub(super) fn advance(db: &Connection, record: &ExportRecord, origin: Origin) -> Result<()> {
    let changed = db
        .prepare_cached(
            "UPDATE exports SET phase=?1, checksum=?2 WHERE task_id=?3 AND destination=?4",
        )?
        .execute(params![
            phase(record.phase),
            checksum(record, origin),
            record.source.task.get(),
            record.destination
        ])?;
    if changed != 1 {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}

fn identity(row: &Row<'_>, name: &str) -> Result<FileIdentity> {
    FileIdentity::new(u128::from_be_bytes(columns::fixed(row, name)?)).ok_or(StoreError::Corrupt)
}

fn decode(row: &Row<'_>, profile: ProfileId) -> Result<(ExportRecord, Origin)> {
    let history = History {
        profile,
        epoch: StoreEpoch::new(row.get("store_epoch")?).ok_or(StoreError::Corrupt)?,
    };
    let origin = Origin {
        execution: ExecutionId::new(row.get("execution_id")?).ok_or(StoreError::Corrupt)?,
        version: SelectionVersion::new(row.get("selection_version")?).ok_or(StoreError::Corrupt)?,
    };
    let source = ExportSource {
        task: TaskId::new(row.get("task_id")?).ok_or(StoreError::Corrupt)?,
        control_version: ControlVersion::new(row.get("control_version")?)
            .ok_or(StoreError::Corrupt)?,
        file: FileId::new(u64::from_be_bytes(columns::fixed(row, "file_id")?))
            .ok_or(StoreError::Corrupt)?,
        identity: identity(row, "source_token")?,
        length: row.get("bytes")?,
    };
    let proof = ExportProof {
        token: identity(row, "token")?,
        inode: u128::from_be_bytes(columns::fixed(row, "inode")?),
        length: source.length,
        digest: columns::fixed(row, "digest")?,
    };
    if proof.token == source.identity || proof.inode == 0 {
        return Err(StoreError::Corrupt);
    }
    let record = ExportRecord {
        history,
        source,
        proof,
        destination: columns::fixed(row, "destination")?,
        parent: columns::fixed(row, "parent")?,
        phase: match row.get_ref("phase")?.as_str() {
            Ok("prepared") => ExportPhase::Prepared,
            Ok("publishing") => ExportPhase::Publishing,
            Ok("published") => ExportPhase::Published,
            _ => return Err(StoreError::Corrupt),
        },
    };
    if checksum(&record, origin) != columns::fixed::<32>(row, "checksum")? {
        return Err(StoreError::Corrupt);
    }
    Ok((record, origin))
}

pub(super) fn load(
    db: &Connection,
    profile: ProfileId,
    task: TaskId,
    destination: [u8; 32],
) -> Result<Option<(ExportRecord, Origin)>> {
    let mut query =
        db.prepare_cached("SELECT * FROM exports WHERE task_id=?1 AND destination=?2")?;
    let mut rows = query.query(params![task.get(), destination])?;
    rows.next()?.map(|row| decode(row, profile)).transpose()
}

pub(super) fn validate(db: &Connection) -> Result<()> {
    // Stream groups from the execution index. Reuse the immutable layout
    // even when all 4096 destinations belong to one large torrent.
    let mut origins =
        db.prepare("SELECT DISTINCT execution_id FROM exports ORDER BY execution_id")?;
    let mut layouts =
        db.prepare("SELECT manifest_id,layout FROM content_layouts WHERE execution_id=?1")?;
    let mut entries = db.prepare(
        "SELECT e.*, s.profile_id, t.control_version AS latest, t.desired='removed' AS removed
         FROM exports e LEFT JOIN store_meta s ON s.singleton=1 LEFT JOIN tasks t USING(task_id)
         WHERE e.execution_id=?1",
    )?;
    let mut groups = origins.query([])?;
    while let Some(group) = groups.next()? {
        let execution = group.get::<_, u64>(0)?;
        let mut layout = layouts.query([execution])?;
        let row = layout.next()?.ok_or(StoreError::Corrupt)?;
        let manifest = ManifestId::new(row.get(0)?).ok_or(StoreError::Corrupt)?;
        let files = selection::decode_layout(manifest, columns::bytes(row, "layout")?)?;
        let mut rows = entries.query([execution])?;
        while let Some(row) = rows.next()? {
            let profile = ProfileId::new(row.get("profile_id")?).ok_or(StoreError::Corrupt)?;
            let (record, origin) = decode(row, profile)?;
            let latest = row.get::<_, u64>("latest")?;
            let version = record.source.control_version.get();
            let file = files
                .file(record.source.file)
                .map_err(|_| StoreError::Corrupt)?;
            if version > latest
                || origin.version.get() > version
                || file.length() != record.source.length
                || (version == latest && row.get::<_, bool>("removed")?)
            {
                return Err(StoreError::Corrupt);
            }
        }
    }
    Ok(())
}
