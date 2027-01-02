//! A replay still needs the request's exact attachment. Its keyed tag
//! identifies the ordered plaintext across randomized resealing.

use super::{
    Admission, Clock, Command, CommitPlan, Connection, Input, Receipt, Request, Result,
    SealedSources, StoreError, admission, commit,
};
use crate::authority;
use ito_ports::{
    acceptance::{ConfigureTask, TaskSetting},
    sources::{SourceBinding, TrackerBatch},
};

fn check(db: &Connection, request: Request, batch: Option<&SealedSources>) -> Result<()> {
    let Command::ConfigureTask(ConfigureTask {
        task,
        setting: TaskSetting::Trackers(expected),
        ..
    }) = request.command
    else {
        return Err(StoreError::InvalidPlan);
    };
    let scope = request.scope;
    authority::check(db, scope)?;
    let current = admission::visible(db, scope, task)?.ok_or(StoreError::Unauthorized)?;
    let binding = SourceBinding {
        profile: scope.profile,
        task,
        source: current.download().source,
    };
    if TrackerBatch::of(batch) != expected || batch.is_some_and(|set| set.binding() != binding) {
        return Err(StoreError::InvalidPlan);
    }
    Ok(())
}

pub(crate) fn prepare_trackers(
    db: &Connection,
    clock: &dyn Clock,
    request: Request,
    batch: Option<&SealedSources>,
) -> Result<Admission> {
    check(db, request.clone(), batch)?;
    admission::prepare(db, clock, request)
}

pub(crate) fn accept_trackers(
    db: &Connection,
    clock: &dyn Clock,
    request: Request,
    plan: &CommitPlan,
    batch: Option<&SealedSources>,
) -> Result<Receipt> {
    check(db, request.clone(), batch)?;
    commit(db, clock, request, plan, Input::Trackers(batch))
}
