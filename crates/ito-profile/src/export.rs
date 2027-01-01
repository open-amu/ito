//! A repeated export resolves the same destination under a current grant.

#[cfg(test)]
mod tests;

mod destination;

use crate::{
    ExportStatus, FileId, PlaybackReader, ProfileClient, ProfileError, StoreFailure, TaskId,
};
use destination::Destination;
use ito_fs::ExportTarget;
use std::{
    path::{Path, PathBuf},
    sync::{
        Mutex, PoisonError, Weak,
        atomic::{AtomicBool, Ordering},
    },
};

/// One request for a complete selected file. The application owns this
/// handle. Only [Self::run] opens files. One copy at a time per profile
/// holds a scheduler slot through synchronous release of the target.
/// Drop an idle request freely. Use [Self::cancel] from another thread
/// to interrupt a running copy.
///
/// ```
/// use ito_profile::Export;
/// fn stop(copy: &Export) { copy.cancel(); }
/// ```
/// ```compile_fail
/// use ito_profile::Export;
/// fn redirect(copy: &mut Export) { copy.path.clear(); }
/// ```
#[must_use]
pub struct Export {
    client: ProfileClient,
    task: TaskId,
    file: FileId,
    path: PathBuf,
    cancelled: AtomicBool,
    active: AtomicBool,
    reader: Mutex<Weak<PlaybackReader>>,
    #[cfg(test)]
    probe: Mutex<Option<tests::Probe>>,
}

impl ProfileClient {
    /// Describe a copy to an absolute file in an existing private directory
    /// outside managed roots and the database directory. Reusing the same
    /// task, file and spelling resolves a lost result after reopening.
    /// Admission, reads and publication all check this original grant.
    pub fn export(&self, task: TaskId, file: FileId, path: &Path) -> Result<Export, ProfileError> {
        self.shared.check_admission()?;
        if !path.is_absolute() || path.file_name().is_none() {
            return Err(StoreFailure::InvalidPlan.into());
        }
        if path.as_os_str().len() > 4096 {
            return Err(StoreFailure::OutOfRange.into());
        }
        Ok(Export {
            client: self.clone(),
            task,
            file,
            path: path.to_owned(),
            cancelled: AtomicBool::default(),
            active: AtomicBool::default(),
            reader: Mutex::default(),
            #[cfg(test)]
            probe: Mutex::default(),
        })
    }
}

struct Running<'a>(&'a Export);

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.0.active.store(false, Ordering::Release);
    }
}

impl Export {
    /// Publish without overwriting, or verify an earlier publication.
    /// Concurrent calls on this object return Busy. Before publication,
    /// interruption can leave a private temporary file. After a lost
    /// acknowledgement use the same destination to inspect the outcome.
    /// Admission shares one retry deadline. Once admitted, each read or
    /// store step has its own wait budget. Use [Self::cancel] to interrupt.
    pub fn run(&self) -> Result<ExportStatus, ProfileError> {
        self.check()?;
        if self.active.swap(true, Ordering::Acquire) {
            return Err(StoreFailure::Busy.into());
        }
        let _running = Running(self);
        let shared = &self.client.shared;
        // A busy destination must release the profile's only copy slot
        // before another admission attempt under the same deadline.
        let (mut export, target) = shared.call(|| {
            self.check()?;
            self.client.task(self.task)?;
            let export = ito_runtime::Export::new(
                &*shared.store,
                self.client.scope,
                self.task,
                self.file,
                &shared.scheduler,
            )?;
            self.check()?;
            let target = ExportTarget::open(&self.path, &shared.database)?;
            Ok((export, target))
        })?;
        export.run(&Destination::new(self, target))
    }

    /// Withdraw the reader and interrupt this handle permanently. A disk
    /// operation already running has to finish. A committed publication
    /// cannot be undone. A new request can inspect it.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        let reader = self
            .reader
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .upgrade();
        if let Some(reader) = reader {
            reader.cancel();
        }
    }

    fn check(&self) -> Result<(), ProfileError> {
        self.client.shared.check_admission()?;
        if self.cancelled.load(Ordering::Acquire) {
            return Err(ProfileError::Cancelled);
        }
        Ok(())
    }

    #[cfg(test)]
    fn reach(&self, cut: tests::Cut) {
        let mut probe = self.probe.lock().expect("probe");
        if probe.as_ref().is_some_and(|(point, _)| *point == cut) {
            let (_, hook) = probe.take().expect("gate");
            drop(probe);
            hook();
        }
    }
}
