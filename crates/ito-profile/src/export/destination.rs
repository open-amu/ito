//! The driver owns the pinned directory and verified playback lease for one
//! run. Cancellation can reach the reader without borrowing the filesystem.

use super::{Export, ExportTarget, FileId, PlaybackReader, ProfileError, StoreFailure, TaskId};
use ito_ports::{
    export::{ExportDestination, ExportLocation, ExportProof},
    playback::{PlaybackGrant, PlaybackSource, PlaybackStore},
};
use std::sync::{Arc, OnceLock};

pub(super) struct Destination<'a> {
    request: &'a Export,
    target: ExportTarget,
    reader: OnceLock<Arc<PlaybackReader>>,
}

impl<'a> Destination<'a> {
    pub(super) fn new(request: &'a Export, target: ExportTarget) -> Self {
        Self {
            request,
            target,
            reader: OnceLock::new(),
        }
    }

    fn stream(
        &self,
        grant: PlaybackGrant,
        mut collect: impl FnMut(&[u8]) -> Result<(), StoreFailure>,
    ) -> Result<(), ProfileError> {
        let reader = self.reader.get().ok_or(StoreFailure::InvalidPlan)?;
        let mut offset = 0u64;
        let mut buffer = vec![0; 64 * 1024];
        loop {
            self.request.check()?;
            let n = reader.read_export(grant, offset, &mut buffer)?;
            if n == 0 {
                if offset != grant.file.length() {
                    return Err(StoreFailure::InvalidPlan.into());
                }
                return Ok(());
            }
            self.request.check()?;
            collect(&buffer[..n])?;
            offset = offset
                .checked_add(n as u64)
                .ok_or(StoreFailure::OutOfRange)?;
        }
    }
}

impl ExportDestination for Destination<'_> {
    type Error = ProfileError;

    fn destination(&self) -> [u8; 32] {
        self.target.destination()
    }
    fn parent(&self) -> [u8; 32] {
        self.target.parent()
    }

    fn store<T>(
        &self,
        mut attempt: impl FnMut() -> Result<T, StoreFailure>,
    ) -> Result<T, ProfileError> {
        self.request.client.shared.call(|| {
            self.request.check()?;
            let result = attempt()?;
            #[cfg(test)]
            super::tests::after_commit(self.request, &self.target);
            Ok(result)
        })
    }

    fn acquire(&self, task: TaskId, file: FileId) -> Result<PlaybackGrant, ProfileError> {
        self.request.check()?;
        let (reader, grant) = self.request.client.export_reader(task, file)?;
        let reader = Arc::new(reader);
        *self
            .request
            .reader
            .lock()
            .map_err(|_| ProfileError::Thread)? = Arc::downgrade(&reader);
        self.reader
            .set(reader)
            .map_err(|_| StoreFailure::InvalidPlan)?;
        self.request.check()?;
        Ok(grant)
    }

    fn stage(&self, grant: PlaybackGrant) -> Result<ExportProof, ProfileError> {
        let app = &self.request.client;
        let token = ExportTarget::new_token()?;
        let mut stage = match grant.source {
            PlaybackSource::Direct(_) => {
                // The same bulk workspace as a file listing. Acquire it only
                // after opening the reader and release it before reading. A
                // direct reader may itself need to load metainfo to renew.
                let (_admission, (_, base, group)) = self.store(|| {
                    let admission = app.shared.scheduler.admit_metainfo()?;
                    Ok((admission, app.shared.store.direct_files(app.scope, grant)?))
                })?;
                let roots = app.shared.roots()?;
                let root = &roots.by_token(base.root)?.root;
                self.target.stage_from(
                    token,
                    root,
                    &base,
                    &group,
                    grant.file.file_id(),
                    grant.file.length(),
                )?
            }
            PlaybackSource::Writer(_) => self.target.stage(token)?,
        };
        #[cfg(test)]
        self.request.reach(super::tests::Cut::Streaming);
        if let Err(error) = self.stream(grant, |bytes| stage.append(bytes)) {
            // Only this uncommitted, still-held allocation can be discarded.
            // A cleanup failure must not mask the original read outcome.
            let _ = stage.cancel();
            return Err(error);
        }
        let proof = stage.finish()?;
        #[cfg(test)]
        self.request.reach(super::tests::Cut::Staged);
        Ok(proof)
    }

    fn recheck(&self, grant: PlaybackGrant) -> Result<(), ProfileError> {
        self.stream(grant, |_| Ok(()))
    }

    fn inspect(&self, proof: &ExportProof) -> Result<ExportLocation, ProfileError> {
        let result = self.target.inspect(proof, || {
            self.request.check().map_err(|_| StoreFailure::Closed)
        });
        self.request.check()?;
        #[cfg(test)]
        if result == Ok(ExportLocation::Prepared) {
            self.request.reach(super::tests::Cut::Inspected);
        }
        if result == Ok(ExportLocation::Conflict) {
            let client = &self.request.client;
            client.shared.call(|| {
                self.request.check()?;
                client.task(self.request.task)
            })?;
        }
        Ok(result?)
    }

    fn publish(&self, proof: &ExportProof, grant: PlaybackGrant) -> Result<(), StoreFailure> {
        #[cfg(test)]
        if self
            .request
            .probe
            .lock()
            .expect("probe")
            .as_ref()
            .is_some_and(|(cut, _)| *cut == super::tests::Cut::Busy)
        {
            return Err(StoreFailure::Busy);
        }
        let client = &self.request.client;
        self.target.publish(
            proof,
            || self.request.check().map_err(|_| StoreFailure::Closed),
            || {
                #[cfg(test)]
                self.request.reach(super::tests::Cut::Verified);
                client.shared.store.recheck_playback(client.scope, grant)
            },
        )?;
        #[cfg(test)]
        self.request.reach(super::tests::Cut::Renamed);
        Ok(())
    }
}
