//! Preserve the physical instruction independently of the revocable
//! overlap. Only an activation may follow a published preparation.

use crate::{Result, StoreError, network::record};
use ito_domain::{NetworkLimits, NetworkSettings};
use ito_ports::network::{NetworkAction, NetworkPhase, NetworkSequence, NetworkStage};
use rusqlite::{Connection, Row};

pub(super) fn decode(
    row: &Row<'_>,
    sequence: NetworkSequence,
) -> Result<(NetworkStage, NetworkSettings)> {
    let physical = record::settings(
        row,
        [
            "session_mask",
            "session_connections",
            "session_download",
            "session_upload",
        ],
    )?;
    let stage = match (
        row.get::<_, String>("stage")?.as_str(),
        row.get::<_, Option<u64>>("prepared_sequence")?,
    ) {
        ("prepare", None) => NetworkStage::Prepare(physical),
        ("activate", Some(prepared))
            if prepared < sequence.get() && physical != NetworkSettings::CLOSED =>
        {
            let parent = NetworkSequence::new(prepared).ok_or(StoreError::Corrupt)?;
            if exceeds_ceiling(physical) {
                NetworkStage::HistoricalActivation(parent, physical)
            } else {
                NetworkStage::Activate(parent)
            }
        }
        _ => return Err(StoreError::Corrupt),
    };
    Ok((stage, physical))
}

fn exceeds_ceiling(physical: NetworkSettings) -> bool {
    physical.limits().is_some_and(|limits| {
        limits.download() > NetworkLimits::MAX_SESSION_RATE
            || limits.upload() > NetworkLimits::MAX_SESSION_RATE
    })
}

// Only the old rate ceiling differed. Check both directions against
// the original policy, including the exact activation, before recovery.
fn historical_target(action: &NetworkAction, target: NetworkSettings) -> Option<NetworkSettings> {
    if action.policy.budget_shares() != std::num::NonZeroU8::MIN {
        return None;
    }
    let requested = action.policy.settings().limits()?;
    let old = i32::MAX as u32 - 1;
    NetworkSettings::new(
        target.capabilities(),
        NetworkLimits::new(
            target.limits()?.connections(),
            requested.download().min(old),
            requested.upload().min(old),
        )?,
    )
}

pub(super) fn valid(
    action: &NetworkAction,
    phase: NetworkPhase,
    physical: NetworkSettings,
    overlap: NetworkSettings,
) -> bool {
    if physical.intersect(overlap) != overlap
        || (phase == NetworkPhase::Unverified && overlap != NetworkSettings::CLOSED)
    {
        return false;
    }
    let target = action.effective().settings();
    match action.stage {
        NetworkStage::Prepare(_) => {
            let allowed = if exceeds_ceiling(physical) {
                historical_target(action, target).unwrap_or(NetworkSettings::CLOSED)
            } else {
                target
            };
            allowed.intersect(physical) == physical
                && (overlap == physical
                    || (phase != NetworkPhase::Pending && overlap == NetworkSettings::CLOSED))
        }
        NetworkStage::Activate(_) => target == physical && overlap != physical,
        NetworkStage::HistoricalActivation(_, saved) => {
            saved == physical
                && overlap != physical
                && historical_target(action, target) == Some(physical)
        }
    }
}

// Intermediate preparations can be superseded. If the serial still exists
// in either slot, however, it must belong to the activating binding.
pub(super) fn validate_predecessors(db: &Connection) -> Result<()> {
    let foreign = db
        .prepare(
            "SELECT 1 FROM network_sessions a JOIN network_sessions p
         ON p.store_epoch=a.store_epoch AND p.slot IN ('origin','latest')
            AND p.sequence=a.prepared_sequence
         WHERE a.prepared_sequence IS NOT NULL AND a.binding_id!=p.binding_id",
        )?
        .exists([])?;
    if foreign {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}
