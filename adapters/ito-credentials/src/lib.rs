//! Profile-scoped protection for durable discovery sources.
//! Hosts own the key store. Storage and transfer code never receive the keys.

mod envelope;
mod keys;
#[cfg(target_os = "macos")]
mod macos;
mod sources;
mod trackers;
pub use trackers::Trackers;

pub use keys::{KeySlot, KeyStore, KeyVersion, SecretKey};
#[cfg(target_os = "macos")]
pub use macos::Keychain;
pub use sources::Vault;

#[cfg(test)]
mod tests;
