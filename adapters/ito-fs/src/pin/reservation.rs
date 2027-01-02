//! A pending claim has no open object. Only the first write may create
//! it, and stale snapshots check the durable result instead of recreating.

use super::{
    Container, FileId, Member, OpenMode, Payload, Pin, Result, StoreFailure, identity, os,
};

impl Pin<FileId> {
    pub(super) fn waiting(container: &Container, payload: &Payload) -> Result<Self> {
        if container.registration().file_store().is_none() {
            return Err(StoreFailure::Unauthorized);
        }
        Ok(Self {
            file: None,
            charge: None,
            changes: super::Changes::Clean,
            binding: super::Binding::Reserved(Default::default()),
            artifact: payload.artifact.clone(),
            member: payload.file_id,
            saved: payload.saved.clone(),
            audit: None,
            #[cfg(windows)]
            since_writeback: 0,
        })
    }
}

impl<K: Copy + Into<Member>> Pin<K> {
    pub(super) fn resolve(
        &self,
        container: &Container,
        mode: OpenMode,
        writing: bool,
    ) -> Result<Option<Self>> {
        let Member::Payload(file_id) = self.member.into() else {
            return Err(StoreFailure::InvalidPlan);
        };
        let payload = Payload {
            file_id,
            artifact: self.artifact.clone(),
            saved: self.saved.clone(),
        };
        // While a reader holds the shared lease no writer can create a file.
        // The sole writer can also reuse that observation for reads, but it
        // must recheck the active claim before the first write.
        let observation = if let super::Binding::Reserved(cache) = &self.binding
            && !writing
        {
            if let Some(inode) = cache.get() {
                let mut saved = payload.saved.ok_or(StoreFailure::InvalidPlan)?;
                saved.inode = *inode;
                inode.map(|_| saved)
            } else {
                let current = container.materialize(&payload, false)?;
                let _ = cache.set(current.as_ref().and_then(|saved| saved.inode));
                current
            }
        } else {
            container.materialize(&payload, writing)?
        };
        let Some(saved) = observation else {
            return Ok(None);
        };
        container.check()?;
        let file = container.open_saved(&saved.path, file_id, &self.artifact, &saved, mode)?;
        let object = identity(&file)?;
        os::check_identity(&file, object)?;
        if Some(object.inode()) != saved.inode.map(|n| n.get()) {
            return Err(StoreFailure::Unauthorized);
        }
        let mut pin = Self::hold(file, self.member, &self.artifact)?;
        pin.saved = Some(saved);
        Ok(Some(pin))
    }
}
