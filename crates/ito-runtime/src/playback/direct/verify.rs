//! Both a reader and a requested recheck need the same content proof.
//! Withdraw completion only after validating the original physical pins.

use super::{Direct, ManagedRead, PlaybackGrant, PlaybackStore, StoreFailure, WorkerError};
use ito_domain::DomainError;
use ito_ports::{acceptance::Scope, store::CommitPlan};

impl<H: ManagedRead> Direct<H> {
    pub(super) fn check_source(&self, grant: PlaybackGrant) -> Result<(), StoreFailure> {
        if grant.source != self.grant.source || grant.control_version != self.grant.control_version
        {
            return Err(StoreFailure::StalePlan);
        }
        Ok(())
    }

    pub(super) fn verify(
        &mut self,
        store: &impl PlaybackStore,
        scope: Scope,
        grant: PlaybackGrant,
        index: u32,
    ) -> Result<(), WorkerError> {
        match self.read(index) {
            Ok(()) => Ok(()),
            Err(StoreFailure::PieceRecheckRequired { piece_index }) if piece_index == index => {
                // Plan without a transaction. A changed intent or execution
                // must also lose the original grant inside the writer.
                let task = store
                    .task(scope, grant.execution().task)?
                    .ok_or(StoreFailure::StalePlan)?;
                let plan =
                    CommitPlan::invalidate_completion(&task, index).map_err(
                        |error| match error {
                            DomainError::InvalidRange | DomainError::VersionExhausted => {
                                StoreFailure::OutOfRange
                            }
                            _ => StoreFailure::StalePlan,
                        },
                    )?;
                self.check_pins()?;
                store.invalidate_completion(scope, grant, plan)?;
                Err(StoreFailure::PieceRecheckRequired { piece_index }.into())
            }
            Err(StoreFailure::PieceRecheckRequired { .. }) => Err(WorkerError::UnmatchedReply),
            Err(error) => Err(error.into()),
        }
    }

    pub(in crate::playback) fn check_pins(&self) -> Result<(), StoreFailure> {
        self.group.check_pins()
    }

    fn read(&mut self, index: u32) -> Result<(), StoreFailure> {
        if self.cached == Some(index) {
            return Ok(());
        }
        self.cached = None;
        let transfer = self.routes.piece(index)?;
        self.bytes.resize(transfer.byte_count(), 0);
        let group = &mut self.group;
        let read = transfer.read(&mut self.bytes, |file, offset, target| {
            let length = match file {
                Some(file) => group.payload_length(file)?,
                None => group.boundary_length(self.boundary)?,
            };
            let end = offset
                .checked_add(target.len() as u64)
                .ok_or(StoreFailure::OutOfRange)?;
            if length < end {
                return Err(StoreFailure::PieceRecheckRequired { piece_index: index });
            }
            match file {
                Some(file) => group.read_payload_at(file, offset, target),
                None => group.read_boundary_at(self.boundary, offset, target),
            }
        });
        read?;
        self.proofs.verify(index, &self.bytes)?;
        self.cached = Some(index);
        Ok(())
    }
}
