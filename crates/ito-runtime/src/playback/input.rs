//! One source per registered task. Only publish a first registration after
//! acquiring physical custody and rechecking the grant under that custody.

use super::{Active, Playback};
use crate::{WorkerError, files::group_bytes, routing::resolve, scheduler::Permit};
use ito_domain::FileManifest;
use ito_ports::{
    files::PayloadRoot,
    playback::{PieceVerifier, PlaybackDriver, PlaybackGrant, PlaybackStore},
    session::DriverResolver,
    sources::MetainfoBytes,
    store::StoreFailure,
};

pub(super) type Build =
    fn(&MetainfoBytes, &FileManifest) -> Result<Box<dyn PieceVerifier>, StoreFailure>;

/// Dependencies for one owner. A driver resolves the original binding,
/// while direct playback needs only a trusted metainfo parser and verifier.
pub enum PlaybackInput<'a, R: ?Sized> {
    /// Live writer with authoritative piece visibility.
    Writer(&'a R),
    /// Writerless group. Construct through [Self::direct].
    Direct(Build),
}

impl<'a, R: ?Sized> From<&'a R> for PlaybackInput<'a, R> {
    fn from(drivers: &'a R) -> Self {
        Self::Writer(drivers)
    }
}

impl<R: ?Sized> PlaybackInput<'_, R> {
    /// Use the original metainfo under a shared physical lock.
    pub fn direct<V: PieceVerifier>() -> Self {
        Self::Direct(|input, layout| Ok(Box::new(V::from_metainfo(input, layout)?)))
    }
}

impl<S: PlaybackStore, F: PayloadRoot, R: DriverResolver<Driver: PlaybackDriver> + ?Sized>
    Playback<'_, S, F, R>
{
    pub(super) fn pin(
        &mut self,
        grant: PlaybackGrant,
        permit: &Permit,
    ) -> Result<Option<F::PayloadGuard>, WorkerError> {
        let (guard, direct) = match self.input {
            PlaybackInput::Writer(drivers) => {
                let session = grant.binding()?.attempt.execution.session;
                let driver = resolve(drivers, session)?;
                if self
                    .store
                    .task(self.scope, self.task)?
                    .ok_or(StoreFailure::Unauthorized)?
                    .rechecking()
                {
                    let _turn = permit.driver_turn(session.instance)?;
                    driver.check_recheck(grant)?;
                }
                let history = self.scope.history();
                let header = self.store.manifest_header(history, self.task)?;
                let _scratch = self.scheduler.ordinary(group_bytes(header.target_count)?)?;
                let base = self.store.manifest(history, self.task)?;
                if base.root != self.root.identity()? || base.artifacts.len() != header.target_count
                {
                    return Err(StoreFailure::Unauthorized.into());
                }
                (Some(self.root.guard_payloads(&base)?), None)
            }
            PlaybackInput::Direct(build) => (None, self.open_direct(grant, build)?),
        };
        self.store.recheck_playback(self.scope, grant)?;
        permit.check_open()?;
        if self.active.is_none() {
            let _registration = self.scheduler.register_playback(self.task)?;
            self.active = Some(match direct {
                Some(state) => Active::Direct {
                    state: Box::new(state),
                    _registration,
                },
                None => Active::Writer { _registration },
            });
        }
        Ok(guard)
    }
}
