//! A page is atomic for identity checks, but each child can advance
//! independently. Never synthesize closure from different observations.

use std::{collections::HashSet, ops::Range};

use ito_ports::control::{Action, Child};
use rusqlite::{Connection, OptionalExtension, params};

use super::Page;
use crate::Result;

enum Change {
    Ignore,
    Advance,
    Conflict,
}

fn compare(stored: [bool; 3], child: &Child) -> Change {
    let observed = [child.stopped, child.closed, child.detached];
    let mut facts = observed.into_iter().zip(stored);
    let advances = facts.clone().any(|(new, old)| new && !old);
    let regresses = facts.any(|(new, old)| !new && old);
    match (advances, regresses) {
        (true, true) => Change::Conflict,
        (true, false) => Change::Advance,
        (false, _) => Change::Ignore,
    }
}

impl<'a> Page<'a> {
    pub(super) fn validate_members(
        db: &Connection,
        action: Action,
        total: usize,
        slots: Range<usize>,
        children: &'a [Child],
    ) -> Result<Option<Self>> {
        let control_id = action.id;
        // Lifetime minus slot is nondecreasing in a strictly increasing list.
        // Leave enough distinct representable lifetimes on both sides of a gap.
        let (mut lower, upper) = db
            .prepare_cached(
                "SELECT coalesce((SELECT lifetime-slot FROM control_children
                                  WHERE control_id=?1 AND slot<?2 ORDER BY slot DESC LIMIT 1),1),
                        coalesce((SELECT lifetime-slot FROM control_children
                                  WHERE control_id=?1 AND slot>=?3 ORDER BY slot LIMIT 1),
                                 ?5-(?4-1))",
            )?
            .query_row(
                params![control_id, slots.start, slots.end, total, i64::MAX],
                |row| Ok((row.get::<_, u64>(0)?, row.get::<_, u64>(1)?)),
            )?;
        let mut member = db.prepare_cached(
            "SELECT lifetime, native_id, stopped, closed, detached
             FROM control_children WHERE control_id=?1 AND slot=?2",
        )?;
        let mut native = db.prepare_cached(
            "SELECT 1 FROM control_children WHERE control_id=?1 AND native_id=?2",
        )?;
        let mut handles = HashSet::new();
        let mut ordered = children.iter().collect::<Vec<_>>();
        ordered.sort_unstable_by_key(|child| child.lifetime.get());
        let end = slots.end;
        let mut updates = Vec::new();
        for (slot, child) in slots.zip(ordered) {
            let lifetime = child.lifetime.get();
            let Some(distance) = lifetime.checked_sub(u64::try_from(slot)?) else {
                return Ok(None);
            };
            if distance < lower
                || distance > upper
                || i64::try_from(lifetime).is_err()
                || i64::try_from(child.native.get()).is_err()
                || !handles.insert(child.native)
            {
                return Ok(None);
            }
            lower = distance;
            let change = member
                .query_row(params![control_id, slot], |row| {
                    if row.get::<_, u64>(0)? != lifetime
                        || row.get::<_, u64>(1)? != child.native.get()
                    {
                        return Ok(Change::Conflict);
                    }
                    Ok(compare([row.get(2)?, row.get(3)?, row.get(4)?], child))
                })
                .optional()?;
            match change {
                Some(Change::Conflict) => return Ok(None),
                Some(Change::Ignore) => continue,
                Some(Change::Advance) => {}
                None if native.exists(params![control_id, child.native])? => return Ok(None),
                None => {}
            }
            // Filtering older children cannot renumber later updates.
            updates.push((slot, child));
        }
        Ok(Some(Self {
            action,
            total,
            end,
            updates,
        }))
    }
}
