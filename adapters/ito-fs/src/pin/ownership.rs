//! Discovery can choose a spelling only when acquiring the group.
//! A parked member always returns to that exact spelling and object.

use super::{
    Access, Artifact, Container, File, FileId, Member, Object, OpenMode, Payload, Pin, Result,
    SavedFile, StoreFailure, identity, lock_member, os,
};

pub(super) enum Binding {
    Reserved(std::sync::OnceLock<Option<core::num::NonZeroU128>>),
    Refused,
    Held(Object),
}

impl Pin<FileId> {
    pub(crate) fn payload(
        container: &Container,
        payload: &Payload,
        path: Option<String>,
        access: Access,
    ) -> Result<Self> {
        let Some(saved) = &payload.saved else {
            return Self::open(container, payload.file_id, &payload.artifact, access);
        };
        if saved.inode.is_none() {
            return Self::waiting(container, payload);
        }
        let mode = match access {
            Access::Read => OpenMode::Read,
            Access::Write => OpenMode::Positioned,
        };
        // Adoption is possible only on first pin. An installed writer must
        // audit exactly the same spelling through its last close.
        let path = path.ok_or(StoreFailure::Unauthorized)?;
        let file = container.open_saved(&path, payload.file_id, &payload.artifact, saved, mode)?;
        if Some(identity(&file)?.inode()) != saved.inode.map(|n| n.get()) {
            return Err(StoreFailure::Unauthorized);
        }
        let mut pin = Self::hold(file, payload.file_id, &payload.artifact)?;
        pin.saved = Some(SavedFile { path, ..*saved });
        Ok(pin)
    }
}

impl<K: Copy + Into<Member>> Pin<K> {
    pub(crate) fn open(
        container: &Container,
        member: K,
        artifact: &Artifact,
        access: Access,
    ) -> Result<Self> {
        let file = container.lookup(member.into(), artifact, access)?;
        Self::hold(file, member, artifact)
    }

    pub(super) fn hold(file: File, member: K, artifact: &Artifact) -> Result<Self> {
        lock_member(&file)?;
        Ok(Self {
            binding: Binding::Held(identity(&file)?),
            charge: None,
            changes: super::Changes::Clean,
            file: Some(os::pin_file(file, member.into())),
            artifact: artifact.clone(),
            member,
            saved: None,
            audit: None,
            #[cfg(windows)]
            since_writeback: 0,
        })
    }

    pub(super) fn current(&self) -> Result<&os::PinnedFile> {
        self.file.as_ref().ok_or(StoreFailure::Unauthorized)
    }

    pub(super) fn current_mut(&mut self) -> Result<&mut os::PinnedFile> {
        self.file.as_mut().ok_or(StoreFailure::Unauthorized)
    }

    pub(crate) fn member(&self) -> K {
        self.member
    }

    pub(crate) fn verify(&self, container: &Container) -> Result<()> {
        match self.binding {
            Binding::Reserved(_) => return Ok(()),
            Binding::Refused => return Err(StoreFailure::Unauthorized),
            Binding::Held(_) => {}
        }
        self.audit_length(container).map(drop)
    }

    // This checks the pinned object without renewing its path audit.
    pub(crate) fn length(&self) -> Result<u64> {
        os::pinned_length(self.current()?, self.object()?)
    }

    pub(crate) fn audit_length(&self, container: &Container) -> Result<u64> {
        container.check()?;
        let Binding::Held(object) = self.binding else {
            return self
                .resolve(container, OpenMode::Read, false)?
                .map_or(Ok(0), |pin| pin.length());
        };
        if self.file.is_none() {
            let file = self.reopen(container, OpenMode::Read)?;
            lock_member(&file)?;
            return os::pinned_length(&os::pin_file(file, self.member.into()), object);
        }
        let length = self.length()?;
        self.reopen(container, OpenMode::Audit)?;
        Ok(length)
    }

    // An audit reopen must match the stamp and the original pin.
    pub(crate) fn reopen(&self, container: &Container, mode: OpenMode) -> Result<File> {
        let Binding::Held(object) = self.binding else {
            return self
                .resolve(container, OpenMode::Read, false)?
                .ok_or(StoreFailure::Unavailable)?
                .reopen(container, mode);
        };
        let file = match (&self.saved, self.member.into()) {
            (Some(saved), Member::Payload(file_id)) => {
                container.open_saved(&saved.path, file_id, &self.artifact, saved, mode)?
            }
            (None, member) => match container.lookup_mode(member, &self.artifact, mode) {
                Err(StoreFailure::Unavailable) if container.member_missing(&self.artifact)? => {
                    return Err(StoreFailure::Unauthorized);
                }
                result => result?,
            },
            (Some(_), Member::Base(_)) => return Err(StoreFailure::InvalidPlan),
        };
        os::check_identity(&file, object)?;
        Ok(file)
    }

    pub(super) fn object(&self) -> Result<Object> {
        match self.binding {
            Binding::Held(object) => Ok(object),
            _ => Err(StoreFailure::Unauthorized),
        }
    }
}
