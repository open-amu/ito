//! A tracker proposal needs verified public metainfo and the same
//! authorization and version on both sides of every key operation.

#[cfg(test)]
mod tests;

use super::{ProfileClient, selection::parse_metainfo};
use crate::{ProfileError, SourceError, StoreFailure, Task, TrackerError};
use ito_credentials::TrackerEdit;
use ito_domain::SourcePrivacy;
use ito_ports::sources::{MetainfoStore, SealedSources, SourceBinding, SourceStore};
use ito_runtime::SourceAccess;
use ito_sqlite::KeyReservation;

impl ProfileClient {
    // The outer call owns the full metainfo admission through publication,
    // and retains a confirmed key insertion across short refusals. Neither
    // a task edit nor a database transaction may span a provider call.
    pub(super) fn prepare_trackers(
        &self,
        current: &Task,
        edit: TrackerEdit<'_>,
        inserted: &mut Option<KeyReservation>,
    ) -> Result<Option<SealedSources>, ProfileError> {
        let task = current.execution().task;
        let check = || -> Result<(), ProfileError> {
            let latest = self.task(task)?;
            if latest.execution() != current.execution()
                || latest.control_version() != current.control_version()
                || latest.download() != current.download()
                || latest.is_released() != current.is_released()
                || latest.is_frozen() != current.is_frozen()
            {
                return Err(StoreFailure::Busy.into());
            }
            self.shared.ensure_open()
        };
        self.shared.ensure_open()?;
        // Files::load_metainfo would reserve the same full workspace again.
        let store = &self.shared.store;
        let bytes = store
            .load_metainfo(self.scope, task)?
            .ok_or(ProfileError::Missing)?;
        if parse_metainfo(bytes)?.is_private() {
            // The same HTTPS origin alone cannot establish site issuance.
            return Err(SourceError::Invalid.into());
        }
        let binding = SourceBinding {
            profile: self.scope.profile,
            task,
            source: current.download().source,
        };
        let batch = store.load_sources(self.scope, task)?;
        if batch.is_none() {
            // A malformed first addition must not provision any keys.
            let TrackerEdit::Add(url) = edit else {
                return Err(SourceError::Invalid.into());
            };
            ito_tracker::check_tracker_edit(url, None).map_err(|error| match error {
                TrackerError::Limit => SourceError::Limit,
                _ => SourceError::Invalid,
            })?;
        }
        check()?;
        let vault = self
            .shared
            .source_vault(SourceAccess::Seal, inserted)
            .map_err(ProfileError::from);
        // A lost key publication reply still needs inspection after shutdown.
        if let Err(error @ ProfileError::Storage(StoreFailure::OutcomeUnknown)) = vault {
            return Err(error);
        }
        check()?;
        let proposal = vault?.edit_trackers(binding, batch.as_ref(), SourcePrivacy::Public, edit);
        check()?;
        Ok(proposal?)
    }
}
