//! Only preflight refusal can retain a previous confirmation. Once the
//! native change starts, any installation failure keeps payload blocked.

use super::{DriverError, Live, Result, Selection};
use ito_lt_sys::NativeError;
use ito_ports::files::{MAX_TARGETS, ManagedPayload, ManagedWrite};

impl<W: ManagedWrite> Live<W> {
    pub(in crate::backend) fn assign(
        &mut self,
        selection: &Selection,
        pins: W::Payload,
    ) -> Result<bool> {
        let flags = selection.priorities(&self.layout);
        let count = self.lifetimes.checked_add(selection.files().len());
        let (Ok(flags), Some(total)) = (flags, count) else {
            pins.close().map_err(DriverError::Storage)?;
            return Ok(false);
        };
        if self.disk.has_data()
            || selection.files().len() > MAX_TARGETS
            || !pins.matches(selection.files())
            || self.installed.as_ref().is_some_and(|prior| {
                prior.selection_version().get() >= selection.selection_version().get()
            })
        {
            pins.close().map_err(DriverError::Storage)?;
            return Ok(false);
        }
        match self.native.select(&flags) {
            Err(NativeError::Invalid | NativeError::Busy) => {
                pins.close().map_err(DriverError::Storage)?;
                Ok(false)
            }
            Err(error) => {
                let _ = pins.close();
                Err(error.into())
            }
            Ok(()) => {
                self.installed = None;
                self.disk
                    .install(selection, pins)
                    .map_err(DriverError::Storage)?;
                self.lifetimes = total;
                self.installed = Some(selection.clone());
                Ok(true)
            }
        }
    }
}
