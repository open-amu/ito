//! Consume the exclusive lock only after matching the original base
//! record. Keep it until all new and retained pins have been dropped.

use super::{Drain, Manifest, Result, check_record, validate};
use crate::{ReadGroup, container::Container};
use ito_ports::files::{Payload, ReplaceMissing};

impl ReplaceMissing for Drain {
    type Pins = ReadGroup;

    fn replace_missing(
        self,
        base: &Manifest,
        selected: &[Payload],
        reserved: &[[u8; 32]],
    ) -> Result<(ReadGroup, Vec<Payload>)> {
        validate(base)?;
        Container::check_payloads(self.guard.anchor(), base, selected)?;
        let root = self.guard.anchor().verified_root()?;
        check_record(&mut self.guard.check_lock(root)?, base)?;
        let container = Container::held(self.guard, base, None)?;
        container.check_base(base)?;
        let after = container.replace_missing(selected, reserved)?;
        let pins = ReadGroup::pin(container, base, &after)?;
        Ok((pins, after))
    }
}
