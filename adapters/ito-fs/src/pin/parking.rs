//! Each payload contributes to the live pressure sample only while its
//! descriptor is held. A failed sync keeps both the file and the charge.

use super::{Access, Container, Member, OpenMode, Pin, Result, StoreFailure, lock_member, os};
use crate::root::Anchor;
use std::sync::Arc;
pub(super) struct Charge(Arc<Anchor>);

impl Drop for Charge {
    fn drop(&mut self) {
        self.0.release_pins(1);
    }
}

impl<K: Copy + Into<Member>> Pin<K> {
    pub(super) fn count(&mut self, container: &Container) {
        if matches!(self.member.into(), Member::Payload(_)) {
            let root = container.registration();
            root.acquire_pins(1);
            self.charge = Some(Charge(Arc::clone(root)));
        }
    }

    pub(super) fn park(&mut self) -> Result<()> {
        self.sync()?;
        self.file = None;
        self.charge = None;
        Ok(())
    }

    pub(crate) fn current_length(&self, container: &Container) -> Result<u64> {
        if self.file.is_none() {
            self.audit_length(container)
        } else {
            self.length()
        }
    }

    pub(super) fn resume(
        &mut self,
        container: &Container,
        access: Access,
        writing: bool,
    ) -> Result<()> {
        container.check()?;
        let mode = match access {
            Access::Read => OpenMode::Read,
            Access::Write if self.supports_offsets() => OpenMode::Positioned,
            Access::Write => OpenMode::Append,
        };
        if !matches!(self.binding, super::Binding::Held(_)) {
            *self = self
                .resolve(container, mode, writing)
                .map_err(|error| match error {
                    StoreFailure::Full if writing => StoreFailure::OutputFull,
                    cause => cause,
                })
                .inspect_err(|cause| {
                    if matches!(
                        cause,
                        StoreFailure::Unauthorized | StoreFailure::OutcomeUnknown
                    ) {
                        self.binding = super::Binding::Refused;
                    }
                })?
                .ok_or(StoreFailure::Unavailable)?;
            self.count(container);
            return Ok(());
        }
        let file = self.reopen(container, mode)?;
        lock_member(&file)?;
        self.file = Some(os::pin_file(file, self.member.into()));
        self.count(container);
        Ok(())
    }
}
