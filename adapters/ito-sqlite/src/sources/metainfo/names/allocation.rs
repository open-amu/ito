//! Only missing selected slots can allocate a new physical file. Never
//! use the position in the filtered display list as a native slot number.

use super::{Connection, FileName, Result, StoreError, TaskId, scan};
use ito_domain::{LayoutEntry, Selection};
use ito_ports::files::Payload;

pub(crate) fn missing_names(
    db: &Connection,
    task: TaskId,
    choice: &Selection,
    existing: &[Payload],
) -> Result<Option<Vec<FileName>>> {
    let mut files = Vec::new();
    let mut selected = choice.files().iter().peekable();
    let mut held = existing.iter().peekable();
    let mut slots = None;
    let mut agrees = true;
    let header = scan(db, task, |file| {
        // All payloads contribute to native offsets, including those the
        // host skipped. Avoid expanding the layout for unnamed inputs.
        let native = slots.get_or_insert_with(|| {
            choice
                .manifest()
                .entries()
                .into_iter()
                .enumerate()
                .filter(|(_, slot)| matches!(slot, LayoutEntry::Payload { .. }))
        });
        let index = file
            .file_id
            .get()
            .checked_sub(1)
            .ok_or(StoreError::Corrupt)?;
        let expected = LayoutEntry::Payload {
            file_id: file.file_id,
            bytes: file.bytes,
        };
        agrees &= native
            .next()
            .is_some_and(|(i, slot)| i as u64 == index && slot == expected);
        if selected.next_if(|id| **id == file.file_id).is_some()
            && held.next_if(|item| item.file_id == file.file_id).is_none()
        {
            files.push(file);
        }
        Ok(())
    })?;
    let Some((title, multi)) = header else {
        return Ok(None);
    };
    if !agrees
        || slots.is_some_and(|mut rest| rest.next().is_some())
        || selected.next().is_some()
        || held.next().is_some()
    {
        return Err(StoreError::InvalidPlan);
    }
    if multi {
        for file in &mut files {
            file.path = format!("{title}/{}", file.path);
        }
    }
    Ok(Some(files))
}
