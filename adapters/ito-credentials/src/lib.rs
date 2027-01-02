//! Profile-scoped protection for durable discovery sources.
//! Hosts own the key store. Storage and transfer code never receive the keys.

#[cfg(any(target_os = "macos", feature = "system-store"))]
mod account;
#[cfg(all(feature = "system-store", target_os = "android"))]
mod android;
mod envelope;
#[cfg(all(feature = "system-store", target_os = "ios"))]
mod ios;
mod keys;
#[cfg(all(feature = "system-store", target_os = "linux"))]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
mod sources;
mod trackers;
#[cfg(all(feature = "system-store", target_os = "windows"))]
mod windows;
#[cfg(all(feature = "system-store", target_os = "android"))]
pub use android::{AndroidContext, AndroidKeyStore};
#[cfg(all(feature = "system-store", target_os = "ios"))]
pub use ios::DataProtectionKeychain;
#[cfg(all(feature = "system-store", target_os = "linux"))]
pub use linux::SecretServiceStore;
pub use trackers::{TrackerSite, Trackers};
#[cfg(all(feature = "system-store", target_os = "windows"))]
pub use windows::UserDataProtection;

pub use keys::{KeySlot, KeyStore, KeyVersion, SecretKey};
#[cfg(target_os = "macos")]
pub use macos::Keychain;
pub use sources::{TrackerEdit, Vault};

#[cfg(test)]
mod tests;
