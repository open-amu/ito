//! All group extensions are additive. Compare existing mappings again after
//! the plan CAS and seal the new membership before the transaction commits.

use super::{check_owner, layout, read};
use crate::{Result, StoreError};
use ito_ports::{
    acceptance::Receipt,
    files::{Payload, SelectionInput},
    store::CommitPlan,
};
use rusqlite::{Connection, params};

fn inserted(changes: usize) -> Result<()> {
    if changes != 1 {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}

pub(crate) fn persist(
    db: &Connection,
    plan: &CommitPlan,
    input: &SelectionInput,
    payloads: &[Payload],
    receipt: Receipt,
) -> Result<()> {
    let task = plan.expected().ok_or(StoreError::InvalidPlan)?;
    check_owner(db, task, input)?;
    let choice = input.choice();
    if payloads
        .iter()
        .map(|item| item.file_id)
        .ne(choice.files().iter().copied())
    {
        return Err(StoreError::InvalidPlan);
    }
    let owner = task.execution().id;
    let execution = owner.get();
    let version = choice.selection_version().get();
    if task.selection().is_none() {
        inserted(db.execute(
            "INSERT INTO content_layouts(execution_id,binding_id,manifest_id,layout)
            VALUES (?1,?2,?3,?4)",
            params![
                execution,
                input.binding().id.get(),
                choice.manifest_id().get(),
                layout::encode(choice.manifest())
            ],
        )?)?;
    }
    inserted(db.execute(
        "INSERT INTO selections(execution_id,manifest_id,selection_version,operation_id,member_count)
         VALUES(?1,?2,?3,?4,?5)",
        params![execution, choice.manifest_id().get(), version, receipt.operation.get(), payloads.len()],
    )?)?;
    let existing = read::existing(db, owner, choice.files())?;
    for item in payloads {
        let raw = item.file_id.get().to_be_bytes();
        match existing.binary_search_by_key(&item.file_id.get(), |p| p.file_id.get()) {
            Ok(index) if &existing[index] != item => return Err(StoreError::InvalidPlan),
            Ok(_) => {}
            Err(_) => {
                let token = item.artifact.identity.get().to_be_bytes();
                inserted(db.execute(
                    "INSERT INTO payloads(execution_id,file_id,file_token) VALUES(?1,?2,?3)",
                    params![execution, raw, token],
                )?)?;
                inserted(db.execute(
                    "INSERT INTO payload_claims(execution_id,file_token) VALUES(?1,?2)",
                    params![execution, token],
                )?)?;
            }
        }
        inserted(db.execute(
            "INSERT INTO selection_members(execution_id,selection_version,file_id)
            VALUES(?1,?2,?3)",
            params![execution, version, raw],
        )?)?;
    }
    if task.selection().is_none() {
        inserted(db.execute(
            "INSERT INTO selection_heads(execution_id,selection_version,confirmations,confirmed)
        VALUES(?1,?2,0,0)",
            [execution, version],
        )?)?;
    } else {
        inserted(db.execute(
            "UPDATE selection_heads SET selection_version=?2,confirmed=0
        WHERE execution_id=?1 AND confirmed=1 AND selection_version+1=?2",
            [execution, version],
        )?)?;
    }
    super::check_replay(db, receipt, input)
}
