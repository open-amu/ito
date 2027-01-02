//! Keep the sealed attachment alive through planning and any confirmed
//! retry. A lost outcome never causes the planner to start again.

use std::mem::size_of_val;

use super::{Arc, Command, Receipt, Request, Service, ServiceError, StoreFailure};
use ito_ports::{
    acceptance::{ConfigureTask, TaskSetting},
    sources::{SealedSources, SourceStore, TrackerBatch},
};

impl<S: SourceStore> Service<S> {
    /// Submit the complete encrypted replacement prepared by the profile
    /// vault. An absent list explicitly clears the last tracker. The
    /// caller owns the metainfo admission through receipt handoff.
    pub fn submit_trackers(
        &self,
        request: Request,
        batch: Option<Arc<SealedSources>>,
    ) -> Result<Receipt, ServiceError> {
        let Command::ConfigureTask(ConfigureTask {
            setting: TaskSetting::Trackers(expected),
            ..
        }) = request.command
        else {
            return Err(StoreFailure::InvalidPlan.into());
        };
        if TrackerBatch::of(batch.as_deref()) != expected {
            return Err(StoreFailure::InvalidPlan.into());
        }
        let mut bytes = size_of_val(&batch);
        if let Some(set) = batch.as_deref() {
            bytes = bytes
                .checked_add(size_of_val(set))
                .and_then(|n| n.checked_add(size_of_val(set.entries())))
                .ok_or(StoreFailure::OutOfRange)?;
            for entry in set.entries() {
                bytes = bytes
                    .checked_add(entry.ciphertext().len())
                    .ok_or(StoreFailure::OutOfRange)?;
            }
        }
        let _permit = self.scheduler.request(&request, bytes)?;
        self.accept_with(
            request.clone(),
            || self.store.prepare_trackers(request.clone(), batch.clone()),
            |plan| {
                self.store
                    .commit_trackers(request.clone(), plan, batch.clone())
            },
        )
    }
}
