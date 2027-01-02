//! Acquire the byte, message and instance budgets atomically or none at all.
//! A stop arriving first must not consume ordinary capacity twice.

use std::collections::HashMap;

use ito_domain::{Binding, InstanceId};
use ito_ports::store::StoreFailure;

use super::{Capacity, Limits};

#[derive(Default)]
pub(super) struct Ledger {
    pub(super) sealed: bool,
    pub(super) file_drain: bool,
    pub(super) exporting: bool,
    pub(super) admissions: super::admission::Admissions,
    pub(super) sending: Vec<Binding>,
    ordinary: Capacity,
    urgent: Capacity,
    bulk: Capacity,
    instances: HashMap<InstanceId, Calls>,
}

#[derive(Clone, Copy, Default)]
struct Calls {
    ordinary: usize,
    urgent: usize,
}

#[derive(Clone, Copy)]
pub(super) enum Lane {
    Ordinary,
    Urgent,
}

impl Calls {
    fn permits(self, lane: Lane, maximum: usize) -> bool {
        if self.ordinary + self.urgent >= maximum {
            return false;
        }
        match lane {
            Lane::Ordinary => self.ordinary < maximum.saturating_sub(1).max(1),
            Lane::Urgent => true,
        }
    }

    fn count(&mut self, lane: Lane) -> &mut usize {
        match lane {
            Lane::Ordinary => &mut self.ordinary,
            Lane::Urgent => &mut self.urgent,
        }
    }
}

impl Ledger {
    pub(super) fn used(&self) -> Capacity {
        // Both lanes share the validated profile ceilings.
        Capacity {
            messages: self.ordinary.messages + self.urgent.messages,
            bytes: self.ordinary.bytes + self.urgent.bytes + self.bulk.bytes,
        }
    }

    fn lane(&mut self, lane: Lane) -> &mut Capacity {
        match lane {
            Lane::Ordinary => &mut self.ordinary,
            Lane::Urgent => &mut self.urgent,
        }
    }

    pub(super) fn acquire(
        &mut self,
        limits: Limits,
        lane: Lane,
        bytes: usize,
        instance: Option<InstanceId>,
    ) -> Result<(), StoreFailure> {
        if self.sealed {
            return Err(StoreFailure::Closed);
        }
        limits.check_bytes(lane, bytes)?;
        if self.used().messages >= limits.total.messages
            || (matches!(lane, Lane::Ordinary)
                && self.ordinary.messages >= limits.ordinary.messages)
        {
            return Err(StoreFailure::Busy);
        }
        if let Some(instance) = instance {
            self.check_call(limits, lane, instance)?;
        }
        self.include(limits, lane, 0, bytes)?;
        self.lane(lane).messages += 1;
        if let Some(instance) = instance {
            *self.instances.entry(instance).or_default().count(lane) += 1;
        }
        Ok(())
    }

    // Growing a permit through the ordinary ceiling transfers its entire
    // charge atomically. A failed attempt leaves the prior charge untouched.
    pub(super) fn include(
        &mut self,
        limits: Limits,
        lane: Lane,
        prior: usize,
        total: usize,
    ) -> Result<(), StoreFailure> {
        let extra = total - prior;
        if limits.large(total) {
            let moving = !limits.large(prior);
            let needed = if moving { total } else { extra };
            if needed > limits.bulk.bytes - self.bulk.bytes
                || (moving && self.bulk.messages >= limits.bulk.messages)
            {
                return Err(StoreFailure::Busy);
            }
            if moving {
                self.lane(lane).bytes -= prior;
                self.bulk.messages += 1;
            }
            self.bulk.bytes += needed;
        } else {
            if extra > limits.total.bytes - self.ordinary.bytes - self.urgent.bytes
                || (matches!(lane, Lane::Ordinary)
                    && extra > limits.ordinary.bytes - self.ordinary.bytes)
            {
                return Err(StoreFailure::Busy);
            }
            self.lane(lane).bytes += extra;
        }
        Ok(())
    }

    pub(super) fn release(
        &mut self,
        limits: Limits,
        lane: Lane,
        bytes: usize,
        instance: Option<InstanceId>,
    ) {
        self.lane(lane).messages -= 1;
        if limits.large(bytes) {
            self.bulk.messages -= 1;
            self.bulk.bytes -= bytes;
        } else {
            self.lane(lane).bytes -= bytes;
        }
        if let Some(instance) = instance {
            self.finish_call(lane, instance);
        }
    }

    fn check_call(
        &self,
        limits: Limits,
        lane: Lane,
        instance: InstanceId,
    ) -> Result<(), StoreFailure> {
        let calls = self.instances.get(&instance).copied().unwrap_or_default();
        if !calls.permits(lane, limits.per_instance) {
            return Err(StoreFailure::Busy);
        }
        Ok(())
    }

    // Long-lived workspaces keep their memory between turns. The driver
    // slot is held only during the turn that actually calls the instance.
    pub(super) fn begin_call(
        &mut self,
        limits: Limits,
        lane: Lane,
        instance: InstanceId,
    ) -> Result<(), StoreFailure> {
        if self.sealed {
            return Err(StoreFailure::Closed);
        }
        self.check_call(limits, lane, instance)?;
        *self.instances.entry(instance).or_default().count(lane) += 1;
        Ok(())
    }

    pub(super) fn finish_call(&mut self, lane: Lane, instance: InstanceId) {
        if let Some(active) = self.instances.get_mut(&instance) {
            *active.count(lane) -= 1;
            if active.ordinary == 0 && active.urgent == 0 {
                self.instances.remove(&instance);
            }
        }
    }
}
