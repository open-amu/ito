//! Profile-scoped protection for durable discovery sources.
//! Hosts own the key store. Storage and transfer code never receive the keys.

mod envelope;
mod keys;
mod sources;

pub use keys::{KeySlot, KeyStore, KeyVersion, SecretKey};
pub use sources::Vault;

#[cfg(test)]
mod tests;
