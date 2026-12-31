//! Recover only under the original stamped parent. A substitute is
//! an occupied spelling, never a source of data or transfer authority.

use super::{Container, Payload, Result, StoreFailure};
use crate::stamp;
use ito_ports::files::MAX_SLOTS;

impl Container {
    pub(crate) fn replace_missing(
        &self,
        selected: &[Payload],
        reserved: &[[u8; 32]],
    ) -> Result<Vec<Payload>> {
        if reserved.len() > MAX_SLOTS || !reserved.is_sorted() {
            return Err(StoreFailure::InvalidPlan);
        }
        // An independent host may have admitted the old private layout.
        // Pin all of it as-is. There is no visible object to recreate.
        if selected.iter().all(|item| item.saved.is_none()) {
            return Ok(selected.to_vec());
        }
        let output = self.output();
        let locations = output.lookup(selected, true)?;
        let mut after = selected.to_vec();
        for (item, location) in after.iter_mut().zip(locations) {
            if location.is_some() {
                continue;
            }
            self.check()?;
            let saved = item.saved.as_ref().ok_or(StoreFailure::InvalidPlan)?;
            let (parent, leaf, token) = output.parent(&saved.path)?;
            if saved.parent != token {
                return Err(StoreFailure::Unauthorized);
            }
            let prefix = saved
                .path
                .strip_suffix(leaf)
                .ok_or(StoreFailure::InvalidPlan)?;
            let name = output.leaf(&parent, prefix, leaf, reserved, Some(leaf))?;
            let path = format!("{prefix}{name}");
            let object = stamp::issue()?;
            if object == item.artifact.identity || object == saved.identity {
                return Err(StoreFailure::Unavailable);
            }
            item.saved = Some(output.create(&parent, path, &name, item, object)?);
        }
        self.check()?;
        Ok(after)
    }
}
