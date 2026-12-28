//! Bind the routing change to the same owner turn as the pin exchange.
//! A refusal must leave the old mapping available for cancellation.

use super::*;
use ito_ports::files::PayloadExchange;

impl<W: ManagedWrite> ManagedDisk<W> {
    pub(crate) fn prepare_exchange(
        &mut self,
        selection: &Selection,
        pins: W::Payload,
        reset: bool,
    ) -> Result<PayloadExchange<'_, W::Payload>> {
        let eligible = if reset {
            matches!(&self.mapping, Mapping::Staging { staged, .. } if staged.matches(selection))
        } else {
            !self.has_data() && self.mapping.replaceable()
        };
        if !eligible || selection.files().len() > MAX_TARGETS || !pins.matches(selection.files()) {
            pins.close()?;
            return Err(StoreFailure::Unauthorized);
        }
        let exchange = self.writer.prepare_exchange(pins)?;
        let PayloadExchange::Ready(install) = exchange else {
            return Ok(exchange);
        };
        let mapping = &mut self.mapping;
        let coverage = &mut self.coverage;
        let next = if reset {
            // Only a failed reset can abandon this staged group now. Its
            // outcome is uncertain, so neither mapping can be used again.
            let Mapping::Staging { next, staged } = std::mem::replace(mapping, Mapping::Detached)
            else {
                return Err(StoreFailure::InvalidPlan);
            };
            Mapping::replay(next, staged)
        } else {
            Mapping::Installed(Routes::new(&self.manifest, selection)?)
        };
        Ok(PayloadExchange::Ready(Box::new(move || {
            install();
            *coverage = Default::default();
            *mapping = next;
        })))
    }
}
