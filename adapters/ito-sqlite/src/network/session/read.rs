//! Join both slots to the same binding lifetime. The origin survives every
//! subsequent policy change and cannot be mistaken for a new send right.

use super::{codec, stage};
use crate::{
    Result, StoreError,
    network::{cutover::Cutover, record},
    projection,
};
use ito_domain::{
    Attempt, Binding, BindingId, ControlVersion, CreateAttempt, NetworkPolicy, NetworkSettings,
    Revision, SourcePrivacy,
};
use ito_ports::{
    network::{NetworkAction, NetworkPhase, NetworkRecord, NetworkSequence, NetworkStage},
    store::{History, StoreEpoch},
};
use rusqlite::{Connection, Row, Rows, params};

pub(super) struct Pair {
    pub(super) origin: NetworkAction,
    pub(super) latest: NetworkRecord,
    active: bool,
}

fn rebuild(
    db: &Connection,
    row: &Row<'_>,
    history: History,
    cutover: Cutover,
    slot: &str,
) -> Result<NetworkRecord> {
    if row.get::<_, String>("slot")? != slot {
        return Err(StoreError::Corrupt);
    }
    let binding = Binding {
        id: BindingId::new(row.get("binding_id")?).ok_or(StoreError::Corrupt)?,
        attempt: CreateAttempt {
            execution: projection::execution(row)?,
            number: Attempt::new(row.get("attempt")?).ok_or(StoreError::Corrupt)?,
        },
    };
    let sequence = NetworkSequence::new(row.get("sequence")?).ok_or(StoreError::Corrupt)?;
    let policy = record::decode(row)?;
    let context = codec::context(row)?;
    let control_version =
        ControlVersion::new(row.get("control_version")?).ok_or(StoreError::Corrupt)?;
    // Preflight can read an older schema before the task edit table exists.
    let transfer = if db.table_exists(Some("main"), "task_edits")? {
        projection::settings::transfer(db, binding.attempt.execution.task, control_version)?
    } else {
        Default::default()
    };
    let store_epoch: u64 = row.get("store_epoch")?;
    let historical = cutover.prior(store_epoch, sequence.get());
    let (stage, physical) = stage::decode(row, sequence, historical)?;
    if matches!(stage, NetworkStage::Activate(prepared) if cutover.prior(store_epoch, prepared.get()))
        || (historical && transfer != Default::default())
    {
        return Err(StoreError::Corrupt);
    }
    let action = NetworkAction {
        history: History {
            epoch: StoreEpoch::new(store_epoch).ok_or(StoreError::Corrupt)?,
            ..history
        },
        binding,
        sequence,
        stage,
        revision: Revision::new(row.get("task_revision")?).ok_or(StoreError::Corrupt)?,
        control_version,
        transfer,
        policy,
        context,
    };
    let (phase, overlap) = codec::observation(row)?;
    let effective = action.effective();
    let settings = effective.settings();
    if action.history.epoch.get() > history.epoch.get()
        || action.control_version.get() > action.revision.get()
        || action.control_version.get() > row.get("current_control")?
        || action.revision.get() > row.get("current_revision")?
        || row.get::<_, u32>("target_mask")? != settings.capabilities().bits()
        || record::flag(row, "explicit_peers")? != effective.explicit_peer_denial().is_none()
        || !stage::valid(&action, phase, settings, physical, overlap)
        || !matches!(row.get_ref("decision")?, rusqlite::types::ValueRef::Blob(bytes)
            if bytes == codec::decision(&effective))
    {
        return Err(StoreError::Corrupt);
    }
    Ok(NetworkRecord {
        action,
        overlap,
        phase,
    })
}

fn next(
    db: &Connection,
    rows: &mut Rows<'_>,
    history: History,
    cutover: Cutover,
) -> Result<Option<Pair>> {
    let Some(row) = rows.next()? else {
        return Ok(None);
    };
    let active = record::flag(row, "active")?;
    let latest = rebuild(db, row, history, cutover, "latest")?;
    let first = rebuild(
        db,
        rows.next()?.ok_or(StoreError::Corrupt)?,
        history,
        cutover,
        "origin",
    )?;
    let origin = first.action;
    let action = &latest.action;
    if !matches!(
        origin.stage,
        NetworkStage::Prepare(NetworkSettings::CLOSED)
            | NetworkStage::HistoricalPreparation(NetworkSettings::CLOSED)
    ) || first.phase != NetworkPhase::Pending
        || first.overlap != NetworkSettings::CLOSED
        || origin.history != action.history
        || origin.binding != action.binding
        || origin.sequence > action.sequence
        || matches!(action.stage, NetworkStage::Activate(prepared)
            | NetworkStage::HistoricalActivation(prepared, _) if prepared < origin.sequence
            || (prepared == origin.sequence && (action.context != origin.context
                || action.effective() != origin.effective()
                || action.policy != origin.policy || action.control_version != origin.control_version
                || latest.overlap != NetworkSettings::CLOSED)))
        || (origin.context.privacy == SourcePrivacy::Private
            && action.context.privacy != SourcePrivacy::Private)
        || origin.control_version.get() > action.control_version.get()
        || origin.revision.get() > action.revision.get()
        || origin.policy.network_version() > action.policy.network_version()
        || (origin.policy.network_version() == action.policy.network_version()
            && origin.policy != action.policy)
        || (origin.sequence == action.sequence
            && (origin != *action || latest.overlap != NetworkSettings::CLOSED))
    {
        return Err(StoreError::Corrupt);
    }
    Ok(Some(Pair {
        origin,
        latest,
        active,
    }))
}

pub(super) fn pair(db: &Connection, history: History, binding: Binding) -> Result<Option<Pair>> {
    let mut query = db.prepare_cached(
        "SELECT * FROM network_history WHERE binding_id=?1 AND store_epoch=?2 ORDER BY slot",
    )?;
    let mut rows = query.query(params![binding.id.get(), history.epoch.get()])?;
    let pair = next(db, &mut rows, history, Cutover::load(db)?)?;
    if rows.next()?.is_some() {
        return Err(StoreError::Corrupt);
    }
    if pair
        .as_ref()
        .is_some_and(|pair| pair.origin.binding != binding)
    {
        return Err(StoreError::UnmatchedBinding);
    }
    Ok(pair)
}

pub(super) fn validate(
    db: &Connection,
    history: History,
    policy: &NetworkPolicy,
    published: Option<NetworkSequence>,
) -> Result<()> {
    stage::validate_predecessors(db)?;
    let cutover = Cutover::load(db)?;
    let mut query = db.prepare("SELECT * FROM network_history ORDER BY binding_id,slot")?;
    let mut rows = query.query([])?;
    while let Some(pair) = next(db, &mut rows, history, cutover)? {
        let action = &pair.latest.action;
        if action.history != history {
            continue;
        }
        if matches!(action.stage, NetworkStage::Activate(prepared)
            | NetworkStage::HistoricalActivation(prepared, _) if Some(prepared) > published)
            || (action.settings() != NetworkSettings::CLOSED
                && Some(pair.origin.sequence) > published)
            || action.policy.network_version() > policy.network_version()
            || (action.policy.network_version() == policy.network_version()
                && action.policy != *policy)
            || (pair.active
                && pair.latest.phase == NetworkPhase::Pending
                && Some(action.sequence) <= published)
        {
            return Err(StoreError::Corrupt);
        }
    }
    Ok(())
}
