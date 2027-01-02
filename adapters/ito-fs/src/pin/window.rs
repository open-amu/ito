//! Bound live descriptors independently of the number of claims. Only
//! release a slot after its pinned object is safely parked.

use super::{Access, Container, FileId, Payload, Pin, Result, StoreFailure};
use crate::open_files::Capacity;
use ito_ports::files::Manifest;
use std::collections::VecDeque;

#[derive(Clone, Copy, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) enum Place {
    Base(usize),
    Payload(usize),
}

pub(crate) struct Window {
    recent: VecDeque<Place>,
    capacity: Capacity,
}

impl Window {
    pub(crate) fn candidate(container: &Container, base: &Manifest, count: usize) -> Self {
        Self {
            recent: VecDeque::new(),
            capacity: Capacity::reserve(container, base.artifacts.len(), count, true),
        }
    }

    pub(crate) fn detach(&mut self) {
        self.recent.retain(|item| matches!(item, Place::Base(_)));
        self.capacity.detach();
    }

    pub(crate) fn install(&mut self, pending: &mut Self) {
        self.capacity.install(&mut pending.capacity);
        self.recent.append(&mut pending.recent);
    }

    pub(crate) fn resident(&self) -> impl Iterator<Item = Place> + '_ {
        self.recent.iter().copied()
    }

    pub(crate) fn base(
        container: &Container,
        base: &Manifest,
        access: Access,
        selected: usize,
    ) -> Result<(Self, Vec<Pin>)> {
        let mut window = Self {
            recent: VecDeque::new(),
            capacity: Capacity::reserve(container, base.artifacts.len(), selected, false),
        };
        let mut files = Vec::with_capacity(base.artifacts.len());
        for (index, artifact) in base.artifacts.iter().enumerate() {
            let mut pin = match Pin::open(container, index, artifact, access) {
                Err(StoreFailure::Unavailable)
                    if matches!(access, Access::Read) && container.member_missing(artifact)? =>
                {
                    return Err(StoreFailure::Unauthorized);
                }
                result => result?,
            };
            if window.recent.len() < window.capacity.limit() {
                window.recent.push_back(Place::Base(index));
            } else {
                pin.park()?;
            }
            files.push(pin);
        }
        Ok((window, files))
    }

    pub(crate) fn payloads(
        &mut self,
        container: &Container,
        payloads: &[Payload],
        access: Access,
    ) -> Result<Vec<Pin<FileId>>> {
        let mut files = Vec::with_capacity(payloads.len());
        let demand = payloads
            .len()
            .min(self.capacity.limit().saturating_sub(self.recent.len()));
        let paths = container.initial_paths(payloads).inspect_err(|cause| {
            if *cause == StoreFailure::Busy {
                container.registration().refused_pins(demand);
            }
        })?;
        for (index, (payload, path)) in payloads.iter().zip(paths).enumerate() {
            let mut pin = Pin::payload(container, payload, path, access).inspect_err(|cause| {
                if *cause == StoreFailure::Busy {
                    container
                        .registration()
                        .refused_pins(demand.saturating_sub(index));
                }
            })?;
            if index < demand && pin.file.is_some() {
                pin.count(container);
                self.recent.push_back(Place::Payload(index));
            } else {
                pin.park()?;
            }
            files.push(pin);
        }
        Ok(files)
    }

    pub(crate) fn touch(
        &mut self,
        place: Place,
        container: &Container,
        access: Access,
        writing: bool,
        base: &mut [Pin],
        selected: &mut [Pin<FileId>],
    ) -> Result<()> {
        if matches!(place,Place::Base(i) if i>=base.len()) {
            return Err(StoreFailure::OutOfRange);
        }
        if self.recent.back() == Some(&place) {
            return Ok(());
        }
        if let Some(index) = self.recent.iter().position(|id| *id == place) {
            self.recent.remove(index);
        } else {
            if self.recent.len() >= self.capacity.limit() {
                match self.recent.front().ok_or(StoreFailure::InvalidPlan)? {
                    Place::Base(i) => base[*i].park()?,
                    Place::Payload(i) => selected[*i].park()?,
                }
                self.recent.pop_front();
            }
            match place {
                Place::Base(i) => base
                    .get_mut(i)
                    .ok_or(StoreFailure::OutOfRange)?
                    .resume(container, access, writing)?,
                Place::Payload(i) => selected
                    .get_mut(i)
                    .ok_or(StoreFailure::Unauthorized)?
                    .resume(container, access, writing)?,
            }
        }
        self.recent.push_back(place);
        Ok(())
    }
}
