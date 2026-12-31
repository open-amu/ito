//! The physical group, proof material and one verified piece live and die
//! together. A change of source always requires a new grant.

mod recheck;
mod verify;

use super::{Active, Playback, ReadTicket};
use crate::{
    WorkerError,
    files::selection_bytes,
    scheduler::{Permit, Reservation},
};
use ito_engine::playback::PIECE_BYTES;
use ito_ports::{
    files::{FileKind, ManagedRead, PayloadRoot, ReadHandle, routing::Routes},
    playback::{PieceVerifier, PlaybackDriver, PlaybackGrant, PlaybackSource, PlaybackStore},
    session::DriverResolver,
    sources::MAX_METAINFO_BYTES,
    store::StoreFailure,
};

pub(super) struct Direct<H> {
    group: H,
    boundary: usize,
    routes: Routes,
    proofs: Box<dyn PieceVerifier>,
    grant: PlaybackGrant,
    scan: Option<recheck::Scan>,
    cached: Option<u32>,
    bytes: Vec<u8>,
    _reservation: Reservation,
    // The last reader may be revoked before the final physical audit ends.
    permit: Permit,
}

impl<S: PlaybackStore, F: PayloadRoot, R: DriverResolver<Driver: PlaybackDriver> + ?Sized>
    Playback<'_, S, F, R>
{
    pub(super) fn open_direct(
        &self,
        grant: PlaybackGrant,
        build: super::input::Build,
    ) -> Result<Option<Direct<F::ReadGroup>>, WorkerError> {
        if !matches!(grant.source, PlaybackSource::Direct(_)) {
            return Err(StoreFailure::StalePlan.into());
        }
        if let Some(Active::Direct { state, .. }) = &self.active {
            state.check_source(grant)?;
            state.check_pins()?;
            return Ok(None);
        }
        let permit = self.scheduler.ordinary(size_of::<Direct<F::ReadGroup>>())?;
        let _scratch = self.scheduler.ordinary(selection_bytes()?)?;
        let (choice, base, payloads) = self.store.direct_files(self.scope, grant)?;
        let layout = choice.manifest();
        if layout.piece_length() > PIECE_BYTES {
            return Err(StoreFailure::OutOfRange.into());
        }
        let mut boundaries = base
            .artifacts
            .iter()
            .enumerate()
            .filter(|(_, item)| item.target.kind == FileKind::Boundary);
        let (boundary, _) = boundaries.next().ok_or(StoreFailure::InvalidPlan)?;
        crate::files::verify_root(self.root, base.root)?;
        if boundaries.next().is_some() {
            return Err(StoreFailure::Unauthorized.into());
        }
        let group = self.root.read_group(&base, &payloads)?;
        self.store.recheck_playback(self.scope, grant)?;
        for file in choice.files() {
            let span = layout.file(*file).map_err(|_| StoreFailure::InvalidPlan)?;
            // A truncated suffix is diagnosed on the corresponding piece.
            // An overlong file has no route for its surplus bytes.
            if group.payload_length(*file)? > span.length() {
                return Err(StoreFailure::Unauthorized.into());
            }
        }
        let _loading = self.scheduler.metainfo(MAX_METAINFO_BYTES)?;
        let input = self
            .store
            .load_metainfo(self.scope, self.task)?
            .ok_or(StoreFailure::StalePlan)?;
        // Reserve the full envelope size for the retained digests.
        // The temporary parse and layout scratch return at the end of open.
        let mut reservation = Reservation::new(self.scheduler);
        let width = usize::try_from(layout.piece_length()).map_err(|_| StoreFailure::OutOfRange)?;
        let table = layout
            .slot_count()
            .checked_mul(crate::files::LAYOUT_SLOT_BYTES)
            .and_then(|slots| slots.checked_add(input.bytes().len()))
            .and_then(|bytes| bytes.checked_add(width))
            .ok_or(StoreFailure::OutOfRange)?;
        reservation.resize(table)?;
        Ok(Some(Direct {
            group,
            boundary,
            routes: Routes::new(layout, &choice)?,
            proofs: build(&input, layout)?,
            grant,
            scan: None,
            cached: None,
            bytes: Vec::with_capacity(width),
            _reservation: reservation,
            permit,
        }))
    }

    pub(super) fn release_group(&mut self) -> Result<(), WorkerError> {
        if let Some(Active::Direct {
            state,
            _registration,
        }) = self.active.take()
        {
            state.group.close()?;
        }
        Ok(())
    }

    // Bound each turn to one whole piece. The worker checks cancellation
    // and deadlines again before scheduling the next local turn.
    pub(super) fn read_direct(
        &mut self,
        ticket: ReadTicket,
        grant: PlaybackGrant,
    ) -> Result<(), WorkerError> {
        self.authorized(ticket.reader)?;
        let cut = self
            .current(ticket)?
            .missing()
            .next()
            .ok_or(StoreFailure::StalePlan)?;
        let index = u32::try_from(cut.piece_index()).map_err(|_| StoreFailure::OutOfRange)?;
        let first = !self.current(ticket)?.started();
        let Some(Active::Direct { state, .. }) = self.active.as_mut() else {
            return Err(StoreFailure::StalePlan.into());
        };
        if first {
            state.check_pins()?;
        }
        state.verify(self.store, self.scope, grant, index)?;
        super::demand::accept(&mut self.readers, index, &state.bytes)
    }
}
