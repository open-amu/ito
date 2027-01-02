//! Verify the entire supplied set before starting a profile. Missing
//! registrations may only be added after checking the live claims.

mod paths;

use super::{ProfileError, ProfileId, ProfileOptions, StoreFailure};
use ito_fs::Root;
use ito_ports::files::{FileIdentity, FileRoot, Manifest};
use std::path::{Path, PathBuf};
use std::sync::Arc;

impl ProfileOptions {
    /// Replace the extra download directories. Keep at most eight including
    /// the default. All paths must be absolute, disjoint and outside the
    /// database file. No files are opened here. Supply every still claimed
    /// root on each open, even when its task has requested removal.
    pub fn additional_roots(mut self, paths: &[PathBuf]) -> Result<Self, ProfileError> {
        let mut checked = paths::checked(&self.database, &self.root, paths)?;
        self.root = checked.remove(0);
        self.additional = checked;
        Ok(self)
    }

    pub(crate) fn validate_roots(&self) -> Result<Vec<PathBuf>, ProfileError> {
        paths::checked(&self.database, &self.root, &self.additional)
    }

    pub(crate) fn create_roots(&self, owner: ProfileId) -> Result<OutputRoots, ProfileError> {
        let paths = self.validate_roots()?;
        RootInspection {
            expected: self.expected,
            entries: paths.into_iter().map(InspectedRoot::Vacant).collect(),
        }
        .register(owner)
    }

    pub(crate) fn open_roots(&self) -> Result<RootInspection, ProfileError> {
        let paths = self.validate_roots()?;
        let mut inspected = RootInspection {
            expected: self.expected,
            entries: Vec::with_capacity(paths.len()),
        };
        for path in paths {
            let entry = match Root::open_downloads(&path) {
                Ok(Some(root)) => {
                    if inspected.expected.is_some_and(|id| id != root.profile()) {
                        return Err(StoreFailure::Unauthorized.into());
                    }
                    inspected.expected = Some(root.profile());
                    let sealed = OutputRoot::new(&path, root)?;
                    if inspected.identities().any(|id| id == sealed.token) {
                        return Err(StoreFailure::Unauthorized.into());
                    }
                    InspectedRoot::Sealed(sealed)
                }
                Ok(None) => InspectedRoot::Vacant(path),
                Err(StoreFailure::InvalidPlan) => return Err(ProfileError::UnsupportedLayout),
                Err(error) => return Err(error.into()),
            };
            inspected.entries.push(entry);
        }
        Ok(inspected)
    }
}

enum InspectedRoot {
    Sealed(OutputRoot),
    Vacant(PathBuf),
}

// Dropping a partial inspection unlocks the entire prefix before waiting.
pub(crate) struct RootInspection {
    expected: Option<ProfileId>,
    entries: Vec<InspectedRoot>,
}

impl RootInspection {
    pub(crate) fn expected(&self) -> Option<ProfileId> {
        self.expected
    }

    pub(crate) fn identities(&self) -> impl Iterator<Item = FileIdentity> + '_ {
        self.entries.iter().filter_map(|entry| match entry {
            InspectedRoot::Sealed(root) => Some(root.token),
            InspectedRoot::Vacant(_) => None,
        })
    }

    pub(crate) fn registered(self) -> Result<OutputRoots, ProfileError> {
        self.finish(None)
    }

    pub(crate) fn register(self, owner: ProfileId) -> Result<OutputRoots, ProfileError> {
        if self.expected.is_some_and(|id| id != owner) {
            return Err(StoreFailure::Unauthorized.into());
        }
        self.finish(Some(owner))
    }

    fn finish(self, owner: Option<ProfileId>) -> Result<OutputRoots, ProfileError> {
        let mut roots = Vec::<OutputRoot>::with_capacity(self.entries.len());
        for entry in self.entries {
            let output = match entry {
                InspectedRoot::Sealed(root) => root,
                InspectedRoot::Vacant(path) => {
                    let id = owner.ok_or(StoreFailure::Unauthorized)?;
                    OutputRoot::new(&path, Root::register_downloads(&path, id)?)?
                }
            };
            if roots.iter().any(|root| root.token == output.token) {
                return Err(StoreFailure::Unauthorized.into());
            }
            roots.push(output);
        }
        Ok(OutputRoots(roots))
    }
}

#[derive(Clone)]
pub(crate) struct OutputRoot {
    pub(crate) token: FileIdentity,
    pub(crate) path: PathBuf,
    pub(crate) root: Arc<Root>,
}

impl OutputRoot {
    fn new(path: &Path, root: Root) -> Result<Self, StoreFailure> {
        Ok(Self {
            token: root.identity()?,
            // Strip redundant separators before constructing absolute file
            // names for a listing.
            path: path.components().collect(),
            root: Arc::new(root),
        })
    }
}

pub(crate) struct OutputRoots(Vec<OutputRoot>);

impl OutputRoots {
    pub(crate) fn configure_files(
        &self,
        store: Arc<dyn ito_ports::files::MaterializationStore>,
        free: Option<u32>,
    ) -> Result<(), StoreFailure> {
        let files = ito_fs::OpenFiles::new(ito_engine::network::file_headroom(free));
        for output in &self.0 {
            output.root.configure_files(store.clone(), files.clone())?;
        }
        Ok(())
    }

    pub(crate) fn take_payload_pressure(&self) -> u32 {
        self.0.iter().fold(0, |count, entry| {
            let pins = u32::try_from(entry.root.take_payload_pressure()).unwrap_or(u32::MAX);
            count.saturating_add(pins)
        })
    }

    pub(crate) fn select(&self, path: Option<&Path>) -> Result<&OutputRoot, StoreFailure> {
        self.0
            .iter()
            .find(|entry| path.is_none_or(|p| p == entry.path))
            .ok_or(StoreFailure::Unauthorized)
    }

    pub(crate) fn by_token(&self, token: FileIdentity) -> Result<&OutputRoot, StoreFailure> {
        self.0
            .iter()
            .find(|entry| entry.token == token)
            .ok_or(StoreFailure::Unauthorized)
    }

    pub(crate) fn check_containers(
        &self,
        all: &[(crate::TaskId, Manifest)],
    ) -> Result<bool, StoreFailure> {
        if all
            .iter()
            .any(|(_, group)| self.by_token(group.root).is_err())
        {
            return Ok(false);
        }
        for output in &self.0 {
            let groups = all
                .iter()
                .filter_map(|(_, group)| (group.root == output.token).then_some(group));
            if !output.root.check_containers(groups)? {
                return Ok(false);
            }
        }
        Ok(true)
    }
}
