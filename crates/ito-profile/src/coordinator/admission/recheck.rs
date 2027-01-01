//! Verified groups use the playback worker even at full download capacity.
//! Before a fresh writer or after an inconclusive direct read, inspect
//! missing members under exclusive custody and the original request.

use super::*;
use ito_ports::acceptance::Scope;

pub(super) fn direct(shared: &Arc<Shared>, task: &Task) -> Result<Option<Parked>, ProfileError> {
    let store = &shared.store;
    if matches!(
        store.metainfo_status(store.history(), task.execution().task)?,
        MetainfoStatus::Absent | MetainfoStatus::Legacy
    ) {
        return Ok(Some(Parked::NoMetainfo));
    }
    let Some(scope) = store.owner_scope(store.history(), task.execution().task)? else {
        return Ok(Some(Parked::Unavailable));
    };
    match shared.playback.start_recheck(shared, scope, task) {
        Err(ProfileError::Storage(StoreFailure::Busy)) => Ok(Some(Parked::Capacity)),
        Err(ProfileError::Closed) if shared.closing.load(std::sync::atomic::Ordering::Acquire) => {
            Ok(None)
        }
        Ok(()) => Ok(None),
        Err(error) => Err(error),
    }
}

pub(super) fn ready(
    slots: &mut Slots,
    shared: &Arc<Shared>,
    task: &Task,
) -> Result<bool, ProfileError> {
    let task_id = task.execution().task;
    if shared.playback.reading_direct(task_id) {
        return Ok(false);
    }
    let store = &shared.store;
    let Some(scope) = store.owner_scope(store.history(), task_id)? else {
        slots.defer(shared, task, Parked::Unavailable);
        return Ok(false);
    };
    let _edit = shared.exclusive(task_id)?;
    let root = shared.output(task_id)?.root;
    if slots.replacement.is_some() {
        slots.defer(shared, task, Parked::Retry);
        return Ok(false);
    }
    shared.begin_replacement(scope.principal)?;
    match shared.files(&root).prepare_replacement(scope, task) {
        Ok(Some(candidate)) => {
            slots.replacement = Some(Box::new(candidate));
            commit(slots, shared, task, scope)?;
            Ok(false)
        }
        Ok(None) if task.direct_playback().is_some() => {
            shared.parking.set(task, Report::Idle);
            direct(shared, task)?;
            Ok(false)
        }
        Ok(None) => Ok(true),
        Err(error) => {
            defer(slots, shared, task, error)?;
            Ok(false)
        }
    }
}

pub(super) fn retry(slots: &mut Slots, shared: &Shared, task: &Task) -> Result<(), ProfileError> {
    let store = &shared.store;
    let Some(scope) = store.owner_scope(store.history(), task.execution().task)? else {
        slots.replacement = None;
        slots.defer(shared, task, Parked::Unavailable);
        return Ok(());
    };
    commit(slots, shared, task, scope)
}

pub(super) fn commit(
    slots: &mut Slots,
    shared: &Shared,
    task: &Task,
    scope: Scope,
) -> Result<(), ProfileError> {
    // Check after reading the grant. If a revoke follows this check,
    // the publication transaction still rejects the superseded grant.
    if !shared.retains_replacement(scope.principal)? {
        slots.replacement = None;
        slots.defer(shared, task, Parked::Unavailable);
        return Ok(());
    }
    let root = shared.output(task.execution().task)?.root;
    let candidate = slots.replacement.as_ref().ok_or(ProfileError::Thread)?;
    #[cfg(test)]
    if shared
        .refuse_replacement
        .try_update(
            std::sync::atomic::Ordering::AcqRel,
            std::sync::atomic::Ordering::Acquire,
            |n| n.checked_sub(1),
        )
        .is_ok()
    {
        return defer(slots, shared, task, StoreFailure::Busy);
    }
    let result = shared.files(&root).replace_missing(scope, candidate);
    // A client renewal can land between any grant lookup and the
    // transaction, even on the first attempt after opening a profile.
    // A physical refusal under the current grant must release the pins.
    if result == Err(StoreFailure::Unauthorized) {
        let store = &shared.store;
        let Some(current) = store.owner_scope(store.history(), task.execution().task)? else {
            slots.replacement = None;
            slots.defer(shared, task, Parked::Unavailable);
            return Ok(());
        };
        if current.principal == scope.principal && current.authorization != scope.authorization {
            return defer(slots, shared, task, StoreFailure::Busy);
        }
    }
    if !matches!(
        result,
        Err(StoreFailure::Busy
            | StoreFailure::Full
            | StoreFailure::OutputFull
            | StoreFailure::OutcomeUnknown)
    ) {
        slots.replacement = None;
    }
    match result {
        Ok(()) => {
            shared.parking.set(task, Report::Idle);
            Ok(())
        }
        Err(error) => defer(slots, shared, task, error),
    }
}

fn defer(
    slots: &mut Slots,
    shared: &Shared,
    task: &Task,
    error: StoreFailure,
) -> Result<(), ProfileError> {
    if error == StoreFailure::Closed && shared.closing.load(std::sync::atomic::Ordering::Acquire) {
        return Ok(());
    }
    let failure = ProfileError::from(error);
    if Shared::terminal(&failure) {
        return Err(failure);
    }
    let reason = match error {
        StoreFailure::OutputFull | StoreFailure::Full => Parked::Space,
        StoreFailure::Busy | StoreFailure::OutcomeUnknown => Parked::Retry,
        _ => Parked::Files,
    };
    slots.defer(shared, task, reason);
    Ok(())
}
