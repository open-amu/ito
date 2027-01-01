//! Supply arbitrary adapter evidence, including internally consistent
//! stamps for the wrong task. No operation can open a real file.

use super::*;
use ito_ports::files::{
    DrainLease, FileRoot, ManagedRead, ReadHandle, ReplaceMissing, ReplacementLease,
};
use std::result::Result as StdResult;

pub(in super::super) struct Probe(ProfileId, Vec<Payload>);

pub(in super::super) fn drain(profile: ProfileId, group: Manifest) -> DrainLease<Probe> {
    DrainLease::acquire(&Probe(profile, Vec::new()), group).expect("exclusive")
}

pub(super) fn lease(
    profile: ProfileId,
    before: &[Payload],
    after: &[Payload],
) -> ReplacementLease<Probe> {
    DrainLease::acquire(&Probe(profile, after.to_vec()), manifest())
        .expect("exclusive")
        .replace_missing(before.to_vec(), &[])
        .expect("pinned")
}

impl FileRoot for Probe {
    type WriteHandle = ();
    type Reader = Self;
    type Drain = Self;

    fn profile(&self) -> ProfileId {
        self.0
    }
    fn identity(&self) -> StdResult<FileIdentity, StoreFailure> {
        Ok(root())
    }
    fn drain(&self, _: &Manifest) -> StdResult<Self, StoreFailure> {
        Ok(Self(self.0, self.1.clone()))
    }
    fn check_targets(&self, _: &[Target]) -> StdResult<(), StoreFailure> {
        unreachable!()
    }
    fn prepare(&self, _: &[Target]) -> StdResult<Manifest, StoreFailure> {
        unreachable!()
    }
    fn write_handle(&self, _: &Manifest) -> StdResult<(), StoreFailure> {
        unreachable!()
    }
    fn reader(&self, _: &Manifest, _: usize) -> StdResult<Self, StoreFailure> {
        unreachable!()
    }
}

impl ReplaceMissing for Probe {
    type Pins = Self;
    fn replace_missing(
        mut self,
        _: &Manifest,
        _: &[Payload],
        _: &[[u8; 32]],
    ) -> StdResult<(Self, Vec<Payload>), StoreFailure> {
        let selected = std::mem::take(&mut self.1);
        Ok((self, selected))
    }
}

impl ReadHandle for Probe {
    fn close(self) -> StdResult<(), StoreFailure> {
        Ok(())
    }
}

impl ManagedRead for Probe {
    fn check_pins(&self) -> StdResult<(), StoreFailure> {
        Ok(())
    }
    fn is_lease_pending(&self) -> bool {
        false
    }
    fn payload_length(&self, _: FileId) -> StdResult<u64, StoreFailure> {
        unreachable!()
    }
    fn boundary_length(&self, _: usize) -> StdResult<u64, StoreFailure> {
        unreachable!()
    }
    fn read_payload_at(&mut self, _: FileId, _: u64, _: &mut [u8]) -> StdResult<(), StoreFailure> {
        unreachable!()
    }
    fn read_boundary_at(&mut self, _: usize, _: u64, _: &mut [u8]) -> StdResult<(), StoreFailure> {
        unreachable!()
    }
}
