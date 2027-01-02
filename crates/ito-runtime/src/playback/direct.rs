//! The physical group, proof material and one verified piece live and die
//! together. A change of source always requires a new grant.

mod recheck;
#[cfg(test)]
mod tests;
mod verify;

use super::{Active, Playback, ReadTicket};
use crate::{
    WorkerError,
    files::selection_bytes,
    scheduler::{Permit, Reservation},
};
use ito_engine::playback::{CACHE_BYTES, PIECE_BYTES, WINDOW_BYTES};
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

// Charge the largest live phase. A streamed copy keeps both the caller
// and native output, one transfer chunk, and both copies of the leaves.
// Scan's Merkle scratch occupies at most half a leaf table instead of
// the native output. The pinned verifier uses just one proof at a time.
fn reserve(
    reservation: &mut Reservation,
    width: u64,
    slots: usize,
    envelope: usize,
) -> Result<usize, StoreFailure> {
    use ito_ports::files::routing::BLOCK;
    if !(1..=PIECE_BYTES).contains(&width) {
        return Err(StoreFailure::OutOfRange);
    }
    let buffer = width.min(WINDOW_BYTES);
    let working = if width > CACHE_BYTES {
        let digests = width.div_ceil(BLOCK) * 32;
        2 * buffer + 2 * digests + (1 << 20)
    } else {
        buffer
    };
    let large = envelope > CACHE_BYTES as usize;
    if large {
        reservation.table(envelope)?;
    }
    let index = reservation.layout(slots)?;
    let total = (working as usize)
        .checked_add(index)
        .and_then(|n| n.checked_add(if large { 0 } else { envelope }))
        .ok_or(StoreFailure::OutOfRange)?;
    reservation.resize(total)?;
    Ok(buffer as usize)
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
        let header = self
            .store
            .manifest_header(self.scope.history(), self.task)?;
        let _scratch = self.scheduler.ordinary(selection_bytes(header.width())?)?;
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
        let width = reserve(
            &mut reservation,
            layout.piece_length().min(layout.total_bytes()),
            layout.slot_count(),
            input.bytes().len(),
        )?;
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
        let range = (cut.piece_length() > CACHE_BYTES).then(|| cut.piece_range());
        state.verify(self.store, self.scope, grant, index, range)?;
        super::demand::accept(&mut self.readers, index, range, &state.bytes)
    }
}
