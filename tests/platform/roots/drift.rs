//! Force a full audit to fail without changing the pinned data. Unix can
//! displace a live path. Windows denies renames but permits stamp changes.

use std::{
    fs,
    path::{Path, PathBuf},
};

pub(super) struct Drift {
    pinned: PathBuf,
    changed: PathBuf,
    foreign: Option<&'static [u8]>,
    #[cfg(windows)]
    stamp: Vec<u8>,
}

impl Drift {
    #[cfg(unix)]
    pub(super) fn new(path: &Path, foreign: Option<&'static [u8]>) -> Self {
        let pinned = path.with_extension("saved");
        fs::rename(path, &pinned).expect("detach pinned file");
        if let Some(bytes) = foreign {
            fs::write(path, bytes).expect("replace file");
        }
        Self {
            pinned,
            changed: path.to_owned(),
            foreign,
        }
    }

    #[cfg(windows)]
    pub(super) fn new(path: &Path, foreign: Option<&'static [u8]>) -> Self {
        super::windows::pinned(path);
        let mut stream = path.as_os_str().to_owned();
        stream.push(":ito.artifact.v1:$DATA");
        let changed = PathBuf::from(stream);
        let stamp = fs::read(&changed).expect("original stamp");
        let bytes = foreign.unwrap_or(b"changed");
        fs::write(&changed, bytes).expect("replace stamp");
        Self {
            pinned: path.to_owned(),
            changed,
            foreign: Some(bytes),
            stamp,
        }
    }

    fn verify(&self) {
        if let Some(bytes) = self.foreign {
            assert_eq!(fs::read(&self.changed).expect("foreign data"), bytes);
        } else {
            assert!(!self.changed.exists());
        }
    }

    pub(super) fn check(&self, expected: &[u8]) {
        self.verify();
        assert_eq!(fs::read(&self.pinned).expect("pinned data"), expected);
    }

    pub(super) fn restore(self) {
        self.verify();
        #[cfg(unix)]
        fs::rename(self.pinned, self.changed).expect("restore original file");
        #[cfg(windows)]
        fs::write(self.changed, self.stamp).expect("restore original stamp");
    }
}
