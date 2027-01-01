//! Preserve the physical instruction independently of the revocable
//! overlap. Only an activation may follow a published preparation.

use crate::{Result, StoreError, network::record};
use ito_domain::{NetworkCapability, NetworkLimits, NetworkSettings};
use ito_ports::network::{NetworkAction, NetworkPhase, NetworkSequence, NetworkStage};
use rusqlite::{Connection, Row};

pub(super) fn decode(
    row: &Row<'_>,
    sequence: NetworkSequence,
    changed_target: bool,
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
    // A changed rule can identify a historical send only if the original
    // evaluation reproduces the entire recorded decision and physical range.
    let historical = changed_target || exceeds_ceiling(physical);
    let stage = match (
        row.get::<_, String>("stage")?.as_str(),
        row.get::<_, Option<u64>>("prepared_sequence")?,
    ) {
        ("prepare", None) if historical => NetworkStage::HistoricalPreparation(physical),
        ("prepare", None) => NetworkStage::Prepare(physical),
        ("activate", Some(prepared))
            if prepared < sequence.get() && physical != NetworkSettings::CLOSED =>
        {
            let parent = NetworkSequence::new(prepared).ok_or(StoreError::Corrupt)?;
            if historical {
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
        [limits.download(), limits.upload()]
            .into_iter()
            .flatten()
            .any(|value| value > NetworkLimits::MAX_SESSION_RATE)
    })
}

// Some older sends also predate the rate ceiling. Check both directions
// against the original policy, including the exact activation.
fn historical_target(action: &NetworkAction, target: NetworkSettings) -> Option<NetworkSettings> {
    if action.policy.budget_shares() != std::num::NonZeroU8::MIN {
        return None;
    }
    let requested = action.policy.settings().limits()?;
    let old = i32::MAX as u32 - 1;
    NetworkSettings::new(
        target.capabilities(),
        NetworkLimits::new(
            Some(target.limits()?.connections()),
            Some(requested.download()?.min(old)),
            Some(requested.upload()?.min(old)),
        )?,
    )
}

pub(super) fn valid(
    action: &NetworkAction,
    phase: NetworkPhase,
    mut target: NetworkSettings,
    physical: NetworkSettings,
    overlap: NetworkSettings,
) -> bool {
    if physical.intersect(overlap) != overlap
        || (phase == NetworkPhase::Unverified && overlap != NetworkSettings::CLOSED)
        || (matches!(
            action.stage,
            NetworkStage::HistoricalPreparation(_) | NetworkStage::HistoricalActivation(..)
        ) && action
            .policy
            .settings()
            .limits()
            .is_some_and(|limits| limits.download().is_none() || limits.upload().is_none()))
    {
        return false;
    }
    if exceeds_ceiling(physical) {
        let Some(earlier) = historical_target(action, target) else {
            return false;
        };
        if direct(physical) || direct(overlap) {
            return false;
        }
        target = earlier;
    }
    match action.stage {
        NetworkStage::Prepare(_) | NetworkStage::HistoricalPreparation(_) => {
            target.intersect(physical) == physical
                && (overlap == physical
                    || (phase != NetworkPhase::Pending && overlap == NetworkSettings::CLOSED))
        }
        NetworkStage::Activate(_) | NetworkStage::HistoricalActivation(..) => {
            target == physical && overlap != physical
        }
    }
}

fn direct(settings: NetworkSettings) -> bool {
    let caps = settings.capabilities();
    caps.contains(NetworkCapability::Ipv6) && !caps.contains(NetworkCapability::Listen)
}

// Old and new rules share a format. Most rows are legal under both.
// The rows that distinguish them must admit one cut between releases,
// including across bindings and superseded preparations.
#[derive(Default)]
pub(super) struct Ipv6History {
    last_old: Option<(u64, NetworkSequence)>,
    first_direct: Option<(u64, NetworkSequence)>,
}

impl Ipv6History {
    pub(super) fn include(&mut self, action: &NetworkAction, overlap: NetworkSettings) {
        let store_epoch = action.history.epoch.get();
        let (prepared, range) = match action.stage {
            NetworkStage::HistoricalPreparation(_) | NetworkStage::HistoricalActivation(..) => {
                self.last_old = self.last_old.max(Some((store_epoch, action.sequence)));
                return;
            }
            NetworkStage::Prepare(range) => (action.sequence, range),
            NetworkStage::Activate(parent) => (parent, overlap),
        };
        if !direct(range) && !direct(action.effective().settings()) {
            return;
        }
        let first = (store_epoch, prepared);
        self.first_direct = Some(self.first_direct.map_or(first, |old| old.min(first)));
    }

    pub(super) fn check(&self, db: &Connection) -> Result<()> {
        if let Some(first) = self.first_direct {
            let format: i32 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
            if format < 17 || self.last_old.is_some_and(|last| last >= first) {
                return Err(StoreError::Corrupt);
            }
        }
        Ok(())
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
