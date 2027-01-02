//! Only empty markers survive between test processes. Slot contents are
//! synthetic and deterministic. No real key material reaches the filesystem.

use super::*;
use std::path::PathBuf;

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Stage {
    Read,
    Sealing,
    Initialize,
    AfterReplay,
    BeforeEncryption,
    AfterEncryption,
    Publish,
}

pub(super) struct Keys {
    markers: PathBuf,
    stage: Stage,
}

impl Keys {
    pub(super) fn options(database: &Path, root: &Path, stage: Stage) -> ProfileOptions {
        let markers = database.with_extension("slots");
        fs::create_dir_all(&markers).expect("private markers");
        ProfileOptions::new(database, root).keys(Arc::new(Self { markers, stage }))
    }

    fn marker(&self, profile: ProfileId, slot: KeySlot) -> PathBuf {
        let name = match slot {
            KeySlot::Replay => 0,
            KeySlot::Encryption(version) => version.get(),
        };
        self.markers.join(format!("{}-{name}", profile.get()))
    }

    pub(super) fn versions(db: &Database) -> std::collections::HashSet<u64> {
        fs::read_dir(db.path().with_extension("slots"))
            .expect("private markers")
            .map(|item| {
                let file = item.expect("marker");
                assert_eq!(file.metadata().expect("empty marker").len(), 0);
                file.file_name()
                    .to_str()
                    .expect("synthetic slot")
                    .rsplit_once('-')
                    .expect("profile and version")
                    .1
                    .parse()
                    .expect("version")
            })
            .collect()
    }
}

impl KeyStore for Keys {
    fn load(&self, profile: ProfileId, slot: KeySlot) -> Result<SecretKey, SourceError> {
        if !self.marker(profile, slot).try_exists().expect("marker") {
            return Err(SourceError::KeyUnavailable);
        }
        let mut value = [1; 32];
        match slot {
            KeySlot::Replay => {}
            KeySlot::Encryption(_) if self.stage == Stage::Sealing => stop("sealing"),
            KeySlot::Encryption(version) => {
                value[0] = 2;
                value[1..9].copy_from_slice(&version.get().to_be_bytes());
            }
        }
        Ok(SecretKey::new(value))
    }

    fn insert(&self, profile: ProfileId, slot: KeySlot, _: &SecretKey) -> Result<(), SourceError> {
        match (slot, self.stage) {
            (_, Stage::Initialize) | (KeySlot::Replay, Stage::AfterReplay) => {}
            (KeySlot::Encryption(_), Stage::BeforeEncryption) => stop("reserved"),
            (KeySlot::Encryption(_), Stage::AfterEncryption | Stage::Publish) => {}
            _ => panic!("unexpected key insertion"),
        }
        fs::File::create_new(self.marker(profile, slot))
            .expect("never overwrite a slot")
            .sync_all()
            .expect("durable marker");
        match self.stage {
            Stage::AfterReplay => stop("replay"),
            Stage::AfterEncryption => stop("inserted"),
            _ => Ok(()),
        }
    }
}
