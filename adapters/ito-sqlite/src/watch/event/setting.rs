//! A retained edit must replay its own exact task state. At the
//! retention boundary neither neighbour is guaranteed to exist.

use super::{Desired, Projection, Result, SelectionStatus, StoreError, encode_stage};
use rusqlite::Connection;
use sha2::{Digest, Sha256};

// Use the public projection at acceptance. Exclude only the retention
// timestamp which the writer assigns separately. No enum discriminants.
pub(crate) fn setting_digest(row: &Projection) -> Result<[u8; 32]> {
    if row.released || row.recheck_requested || row.selection_rejection.is_some() {
        return Err(StoreError::Corrupt);
    }
    let mut hash = Sha256::new();
    hash.update(b"ito/setting-event/1");
    for field in [
        row.sequence.get(),
        row.task.get(),
        row.revision.get(),
        row.control_version.get(),
    ] {
        hash.update(field.to_be_bytes());
    }
    hash.update([
        match row.desired {
            Desired::Run => 0,
            Desired::Paused => 1,
            Desired::Removed => return Err(StoreError::Corrupt),
        },
        u8::from(row.frozen),
        u8::from(row.paused),
    ]);
    hash.update(encode_stage(row.creation));
    hash.update([0]);
    let latest = row.latest_selection;
    hash.update(latest.map_or(0, |key| key.manifest_id.get()).to_be_bytes());
    hash.update(
        latest
            .map_or(0, |key| key.selection_version.get())
            .to_be_bytes(),
    );
    let (kind, number) = match row.selection {
        None => (0, 0),
        Some(SelectionStatus::Pending(key)) => (1, key.selection_version.get()),
        Some(SelectionStatus::Confirmed(key)) => (2, key.selection_version.get()),
    };
    hash.update([kind]);
    hash.update(number.to_be_bytes());
    if let Some(progress) = row.progress {
        let (label, verified, wanted) = crate::projection::completion::encode(progress)?;
        hash.update(label);
        hash.update(verified.to_be_bytes());
        hash.update(wanted.to_be_bytes());
    }
    Ok(hash.finalize().into())
}

pub(crate) fn validate_setting_events(db: &Connection) -> Result<()> {
    let mut events = db.prepare(
        "SELECT e.*,NULL AS declined,NULL AS refusal FROM watch_events e
         WHERE kind IN ('configure_sharing','configure_task') OR setting_digest IS NOT NULL OR setting_command IS NOT NULL",
    )?;
    let mut rows = events.query([])?;
    while let Some(row) = rows.next()? {
        super::decode(row)?;
    }
    Ok(())
}
