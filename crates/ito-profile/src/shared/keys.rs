//! Write versions belong to the profile. Only the exclusive metainfo
//! admission may initialize them or publish a finished rotation.

use super::{Provider, Shared};
use crate::ProfileOptions;
use crate::{KeySlot, KeyVersion, SourceError, StoreFailure};
use ito_credentials::Vault;
use ito_runtime::{SourceAccess, SourceAdmissionError};
use ito_sqlite::KeyReservation;

impl Shared {
    fn provider(&self) -> Result<&dyn crate::KeyStore, SourceError> {
        self.keys
            .as_deref()
            .map(|keys| keys as _)
            .ok_or(SourceError::KeyUnavailable)
    }

    pub(crate) fn vault(&self) -> Result<Vault<'_>, SourceError> {
        Ok(Vault::reader(
            self.provider()?,
            self.store.history().profile,
        ))
    }

    pub(crate) fn source_vault(
        &self,
        access: SourceAccess,
        inserted: &mut Option<KeyReservation>,
    ) -> Result<Vault<'_>, SourceAdmissionError> {
        match access {
            SourceAccess::Replay => Ok(self.vault()?),
            SourceAccess::Seal => {
                let keys = self.provider()?;
                let key_version = match self.store.active_key()? {
                    Some(current) => current,
                    None => self.rotate(inserted)?,
                };
                Ok(Vault::new(keys, self.store.history().profile, key_version))
            }
        }
    }

    // The caller retains a confirmed insertion across short refusals.
    // A lost store reply can only be resolved by inspecting the same slot.
    pub(crate) fn rotate(
        &self,
        inserted: &mut Option<KeyReservation>,
    ) -> Result<KeyVersion, SourceAdmissionError> {
        let reservation = if let Some(ticket) = inserted {
            *ticket
        } else {
            let keys = self.provider()?;
            let profile = self.store.history().profile;
            let ticket = self.store.reserve_key()?;
            let vault = Vault::new(keys, profile, ticket.key_version());
            // A kill between inserting replay and inserting encryption
            // leaves a usable replay slot. Never overwrite it. Even a
            // released source or a previous rotation precludes provision.
            if ticket.can_provision() && keys.load(profile, KeySlot::Replay).is_err() {
                vault.provision()?;
            } else {
                vault.rotate()?;
            }
            *inserted = Some(ticket);
            ticket
        };
        match self.store.publish_key(reservation) {
            Ok(()) => Ok(reservation.key_version()),
            Err(StoreFailure::OutcomeUnknown)
                if self.store.active_key() == Ok(Some(reservation.key_version())) =>
            {
                Ok(reservation.key_version())
            }
            Err(error) => Err(error.into()),
        }
    }
}

#[cfg(target_os = "linux")]
pub(super) fn platform(_: &ProfileOptions) -> Option<Provider> {
    let directory = std::env::var_os("XDG_RUNTIME_DIR")?;
    Some(std::sync::Arc::new(
        ito_credentials::SecretServiceStore::desktop(std::path::Path::new(&directory)).ok()?,
    ))
}

#[cfg(windows)]
pub(super) fn platform(options: &ProfileOptions) -> Option<Provider> {
    Some(std::sync::Arc::new(
        ito_credentials::UserDataProtection::new(options.database.parent()?).ok()?,
    ))
}

#[cfg(target_os = "ios")]
pub(super) fn platform(_: &ProfileOptions) -> Option<Provider> {
    Some(std::sync::Arc::new(ito_credentials::DataProtectionKeychain))
}

#[cfg(target_os = "android")]
pub(super) fn platform(options: &ProfileOptions) -> Option<Provider> {
    Some(options.android.as_ref()?.keys()?)
}

// macOS requires an explicit chain.
#[cfg(not(any(target_os = "linux", windows, target_os = "ios", target_os = "android")))]
pub(super) fn platform(_: &ProfileOptions) -> Option<Provider> {
    None
}
