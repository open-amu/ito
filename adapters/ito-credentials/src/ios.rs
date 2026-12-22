//! iOS uses the signed app's data-protection keychain. Only SecItemAdd
//! has the required insert-only semantics for replay and rotation slots.

use crate::{
    KeySlot, KeyStore, SecretKey,
    account::{SERVICE, account},
};
use core_foundation::data::CFData;
use ito_ports::{sources::SourceError, store::ProfileId};
use security_framework::{
    item::{ItemAddOptions, ItemAddValue, ItemClass, Location},
    passwords::{PasswordOptions, generic_password},
};
use zeroize::Zeroizing;

/// Non-synchronizing items in the host app's default access group.
/// The host must preserve its signing identity and access group on updates.
/// Keep the platform's `WhenUnlocked` protection for both replay and
/// encryption slots. If locking makes a key unavailable, defer the affected
/// announce and retry after unlock. No background access is required.
/// Disabling synchronization does not prohibit migration in a device backup.
pub struct DataProtectionKeychain;

impl KeyStore for DataProtectionKeychain {
    fn load(&self, profile: ProfileId, slot: KeySlot) -> Result<SecretKey, SourceError> {
        let options = PasswordOptions::new_generic_password(SERVICE, &account(profile, slot));
        let bytes =
            Zeroizing::new(generic_password(options).map_err(|_| SourceError::KeyUnavailable)?);
        Ok(SecretKey::new(
            bytes
                .as_slice()
                .try_into()
                .map_err(|_| SourceError::KeyUnavailable)?,
        ))
    }

    fn insert(
        &self,
        profile: ProfileId,
        slot: KeySlot,
        key: &SecretKey,
    ) -> Result<(), SourceError> {
        ItemAddOptions::new(ItemAddValue::Data {
            class: ItemClass::generic_password(),
            data: CFData::from_buffer(key.as_bytes()),
        })
        .set_location(Location::DataProtectionKeychain)
        .set_service(SERVICE)
        .set_account_name(account(profile, slot))
        .add()
        .map_err(|_| SourceError::KeyUnavailable)
    }
}
