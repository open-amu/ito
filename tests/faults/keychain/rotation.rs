//! A process can die on either side of the insert-only system call. Even an
//! inserted key cannot be published until rotation returns to its caller.

use super::process;
use ito_credentials::{KeySlot, KeyStore, KeyVersion, Keychain, SecretKey, Vault};
use ito_ports::{sources::SourceError, store::ProfileId};
use security_framework::os::macos::keychain::{CreateOptions, SecKeychain};
use std::path::Path;

const PASSWORD: &str = "fixture-only";
pub(super) const INITIAL: KeyVersion = KeyVersion::new(1).expect("original");
const INTERRUPTED: KeyVersion = KeyVersion::new(2).expect("in flight");
pub(super) const CURRENT: KeyVersion = KeyVersion::new(3).expect("replacement");

pub(super) fn open(dir: &Path, create: bool) -> Keychain {
    let path = dir.join("synthetic.keychain");
    let chain = if create {
        CreateOptions::new()
            .password(PASSWORD)
            .prompt_user(false)
            .create(&path)
            .expect("create private keychain")
    } else {
        let mut chain = SecKeychain::open(&path).expect("open private keychain");
        chain.unlock(Some(PASSWORD)).expect("test password");
        chain
    };
    Keychain::new(chain)
}

struct Rotating<'a> {
    chain: &'a Keychain,
    before: bool,
}

impl KeyStore for Rotating<'_> {
    fn load(&self, profile: ProfileId, slot: KeySlot) -> Result<SecretKey, SourceError> {
        self.chain.load(profile, slot)
    }

    fn insert(
        &self,
        profile: ProfileId,
        slot: KeySlot,
        key: &SecretKey,
    ) -> Result<(), SourceError> {
        assert_eq!(slot, KeySlot::Encryption(INTERRUPTED));
        if self.before {
            process::cut();
        }
        self.chain.insert(profile, slot, key)?;
        process::cut()
    }
}

pub(super) fn interrupt(chain: &Keychain, profile: ProfileId, before: bool) -> ! {
    assert!(matches!(
        chain.load(profile, KeySlot::Encryption(INTERRUPTED)),
        Err(SourceError::KeyUnavailable)
    ));
    let store = Rotating { chain, before };
    Vault::new(&store, profile, INTERRUPTED)
        .rotate()
        .expect("reach key insertion");
    panic!("rotation must not return");
}

pub(super) fn replacement(chain: &Keychain, profile: ProfileId) {
    // The previous insert survived but its result did not. Never overwrite
    // that slot or publish its reference as if the caller had seen success.
    assert!(
        chain
            .load(profile, KeySlot::Encryption(INTERRUPTED))
            .is_ok()
    );
    assert_eq!(
        Vault::new(chain, profile, INTERRUPTED).rotate(),
        Err(SourceError::KeyUnavailable)
    );
    Vault::new(chain, profile, CURRENT)
        .rotate()
        .expect("fresh slot");
}

// Restrict a read to one version and the replay key. This checks the
// version actually requested by Vault without parsing its private format.
pub(super) struct Only<'a>(&'a Keychain, KeyVersion);

impl<'a> Only<'a> {
    pub(super) fn new(chain: &'a Keychain, allowed: KeyVersion) -> Self {
        Self(chain, allowed)
    }
}

impl KeyStore for Only<'_> {
    fn load(&self, profile: ProfileId, slot: KeySlot) -> Result<SecretKey, SourceError> {
        match slot {
            KeySlot::Replay => self.0.load(profile, slot),
            KeySlot::Encryption(requested) if requested == self.1 => self.0.load(profile, slot),
            KeySlot::Encryption(_) => Err(SourceError::KeyUnavailable),
        }
    }

    fn insert(&self, _: ProfileId, _: KeySlot, _: &SecretKey) -> Result<(), SourceError> {
        panic!("verification cannot create keys")
    }
}
