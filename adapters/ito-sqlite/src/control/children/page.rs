//! Lifetime order fixes each slot independently of page arrival order and size.
//! Only the two surrounding rows and identities touched by this page are needed.

use std::collections::HashSet;

use rusqlite::{Connection, params};

use super::Page;
use crate::Result;

impl Page<'_> {
    pub(super) fn compatible(&self, db: &Connection) -> Result<bool> {
        let control_id = self.action.id;
        // Positive lifetimes are strictly increasing. Hence lifetime - slot
        // never decreases, even across holes: every missing slot still needs
        // a distinct representable lifetime between its two known neighbours.
        let (mut lower, upper) = db
            .prepare_cached(
                "SELECT coalesce((SELECT lifetime-slot FROM control_children
                                  WHERE control_id=?1 AND slot<?2 ORDER BY slot DESC LIMIT 1),1),
                        coalesce((SELECT lifetime-slot FROM control_children
                                  WHERE control_id=?1 AND slot>=?3 ORDER BY slot LIMIT 1),
                                 ?5-(?4-1))",
            )?
            .query_row(
                params![
                    control_id,
                    self.slots.start,
                    self.slots.end,
                    self.total,
                    i64::MAX
                ],
                |row| Ok((row.get::<_, u64>(0)?, row.get::<_, u64>(1)?)),
            )?;
        let mut conflict = db.prepare_cached(
            "SELECT 1 FROM control_children WHERE control_id=?1 AND slot=?2
                 AND (lifetime!=?3 OR native_id!=?4 OR stopped>?5 OR closed>?6 OR detached>?7)
             UNION ALL
             SELECT 1 FROM control_children WHERE control_id=?1 AND native_id=?4 AND slot!=?2",
        )?;
        let mut handles = HashSet::new();
        for (slot, child) in self.members() {
            let lifetime = child.lifetime.get();
            let Some(distance) = lifetime.checked_sub(u64::try_from(slot)?) else {
                return Ok(false);
            };
            if distance < lower
                || distance > upper
                || i64::try_from(lifetime).is_err()
                || i64::try_from(child.native.get()).is_err()
                || !handles.insert(child.native)
                || conflict.exists(params![
                    control_id,
                    slot,
                    lifetime,
                    child.native,
                    child.stopped,
                    child.closed,
                    child.detached
                ])?
            {
                return Ok(false);
            }
            lower = distance;
        }
        Ok(true)
    }
}
