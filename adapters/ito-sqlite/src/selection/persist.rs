//! All group extensions are additive. Compare existing mappings again after
//! the plan CAS and seal the new membership before the transaction commits.

use super::{check_owner, layout, read, saved};
use crate::{Result, StoreError};
use ito_ports::{
    acceptance::Receipt,
    files::{Payload, SelectionInput, SelectionOrigin},
    store::{CommitPlan, History},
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
    history: History,
    plan: &CommitPlan,
    input: &SelectionInput,
    payloads: &[Payload],
    receipt: Receipt,
) -> Result<()> {
    let choice = input.choice();
    let task = if let Some(task) = plan.expected() {
        check_owner(db, history, task, input)?;
        task
    } else {
        // The task was just created in this transaction. No earlier
        // selection exists to replace, even for an immediate start.
        let SelectionOrigin::Metainfo(content) = input.origin() else {
            return Err(StoreError::InvalidPlan);
        };
        let next = plan.next();
        if next.latest_selection() != Some(choice.key())
            || choice.selection_version() != ito_domain::SelectionVersion::INITIAL
        {
            return Err(StoreError::InvalidPlan);
        }
        crate::sources::metainfo::check_registration(db, receipt.task, Some(content))?;
        crate::sources::check_layout(db, receipt.task, choice.manifest())?;
        next
    };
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
    let initial = choice.selection_version() == ito_domain::SelectionVersion::INITIAL;
    if initial {
        let binding = match input.origin() {
            SelectionOrigin::Writer(binding) => Some(binding.id.get()),
            SelectionOrigin::Metainfo(_) => None,
        };
        inserted(db.execute(
            "INSERT INTO content_layouts(execution_id,binding_id,manifest_id,layout)
            VALUES (?1,?2,?3,?4)",
            params![
                execution,
                binding,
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
    let mut names = saved::names(db, task.execution(), choice, &existing)?;
    let mut new_payload = db
        .prepare_cached("INSERT INTO payloads(execution_id,file_id,file_token) VALUES(?1,?2,?3)")?;
    let mut claim =
        db.prepare_cached("INSERT INTO payload_claims(execution_id,file_token) VALUES(?1,?2)")?;
    let mut select = db.prepare_cached(
        "INSERT INTO selection_members(execution_id,selection_version,file_id) VALUES(?1,?2,?3)",
    )?;
    for page in payloads.chunks(crate::member_pages::SIZE) {
        for item in page {
            let raw = item.file_id.get().to_be_bytes();
            match existing.binary_search_by_key(&item.file_id.get(), |p| p.file_id.get()) {
                Ok(index) if &existing[index] != item => return Err(StoreError::InvalidPlan),
                Ok(_) => {}
                Err(_) => {
                    let token = item.artifact.identity.get().to_be_bytes();
                    inserted(new_payload.execute(params![execution, raw, token])?)?;
                    inserted(claim.execute(params![execution, token])?)?;
                    saved::insert(db, receipt.task, item, names.as_mut())?;
                }
            }
            inserted(select.execute(params![execution, version, raw])?)?;
        }
    }
    if initial {
        inserted(db.execute(
            "INSERT INTO selection_heads(execution_id,selection_version,pending_version,
                                         confirmed_version,confirmations,rejections)
             VALUES(?1,?2,?2,NULL,0,0)",
            [execution, version],
        )?)?;
    } else {
        inserted(db.execute(
            "UPDATE selection_heads SET selection_version=?2,pending_version=?2
             WHERE execution_id=?1 AND selection_version+1=?2 AND
                (pending_version IS NULL OR EXISTS (
                    SELECT 1 FROM replaceable_selections WHERE execution_id=?1))",
            [execution, version],
        )?)?;
    }
    super::check_replay(db, receipt, input)
}
