//! Keep an independent reader open throughout the check so a serial
//! scheduler cannot hide an exclusive read or an unprotected insertion.

use super::NEXT;
use ito_credentials::{KeySlot, KeyStore, Vault};
use ito_ports::sources::{SealedSources, SourceError};
use std::{
    fs::File,
    path::Path,
    sync::Barrier,
    thread,
    time::{Duration, Instant},
};

pub(super) fn readers_share_the_collection_and_fence_rotation(
    home: &Path,
    store: &(impl KeyStore + Sync),
    original: &SealedSources,
) {
    let reader = File::open(home.join("ito-source-keys.lock")).expect("collection lock");
    reader.try_lock_shared().expect("independent reader");
    let profile = original.binding().profile;
    let start = Barrier::new(4);
    thread::scope(|threads| {
        for _ in 0..4 {
            threads.spawn(|| {
                start.wait();
                Vault::new(store, profile, NEXT)
                    .verify(original)
                    .expect("concurrent replay and encryption slot reads");
            });
        }
    });

    let before = Instant::now();
    let vault = Vault::new(store, profile, NEXT);
    assert_eq!(vault.rotate(), Err(SourceError::KeyUnavailable));
    assert!(before.elapsed() >= Duration::from_millis(250));
    assert!(store.load(profile, KeySlot::Encryption(NEXT)).is_err());
    // The caller retries this same rotation after the independent reader exits.
    drop(reader);
}
