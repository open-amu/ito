//! Issue in one transaction with the original snapshot. Only an exact
//! readback may change the phase, and never the inputs of that send.

use super::{codec, record::rate};
use crate::{Result, StoreError};
use ito_domain::NetworkLimits;
use ito_ports::network::{NetworkPhase, NetworkRecord, NetworkStage};
use rusqlite::{Connection, params};

const INSERT: &str = "INSERT INTO network_sessions(
    binding_id,slot,store_epoch,sequence,phase,task_revision,control_version,
    network_version,capabilities,connection_limit,download_limit,upload_limit,
    metered,low_battery,paused,switching,
    build_mask,driver_mask,probe_mask,source_mask,user_mask,privacy,output_authorized,
    decision,overlap_mask,overlap_connections,overlap_download,overlap_upload,
    stage,prepared_sequence,session_mask,session_connections,session_download,session_upload,
    target_mask,explicit_peers,budget_shares,requested_connections)
    VALUES (?1,?2,?3,?4,'pending',?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,
            ?16,?17,?18,?19,?20,?21,?22,?23,?24,?25,?26,?27,?28,?29,?30,?31,?32,?33,?34,?35,?36,?37)";

const ADVANCE: &str = "UPDATE network_sessions SET
    sequence=?4,phase='pending',task_revision=?5,control_version=?6,
    network_version=?7,capabilities=?8,connection_limit=?9,download_limit=?10,upload_limit=?11,
    metered=?12,low_battery=?13,paused=?14,switching=?15,
    build_mask=?16,driver_mask=?17,probe_mask=?18,source_mask=?19,user_mask=?20,
    privacy=?21,output_authorized=?22,decision=?23,
    overlap_mask=?24,overlap_connections=?25,overlap_download=?26,overlap_upload=?27,
    stage=?28,prepared_sequence=?29,session_mask=?30,session_connections=?31,
    session_download=?32,session_upload=?33,target_mask=?34,explicit_peers=?35,budget_shares=?36,
    requested_connections=?37
    WHERE binding_id=?1 AND slot=?2 AND store_epoch=?3";

fn issue(db: &Connection, slot: &str, sql: &str, record: &NetworkRecord) -> Result<()> {
    let action = &record.action;
    let settings = action.policy.settings();
    let limits = settings.limits();
    let conditions = action.policy.conditions();
    let context = action.context;
    let overlap = record.overlap.limits();
    let (stage, prepared) = match action.stage {
        NetworkStage::Prepare(_) => ("prepare", None),
        NetworkStage::HistoricalPreparation(_) | NetworkStage::HistoricalActivation(..) => {
            return Err(StoreError::Corrupt);
        }
        NetworkStage::Activate(sequence) => ("activate", Some(sequence.get())),
    };
    let effective = action.effective();
    let physical = action.settings();
    let budgets = physical.limits();
    let changed = db.execute(
        sql,
        params![
            action.binding.id.get(),
            slot,
            action.history.epoch.get(),
            action.sequence.get(),
            action.revision.get(),
            action.control_version.get(),
            action.policy.network_version().get(),
            settings.capabilities().bits(),
            limits.map(NetworkLimits::connections),
            rate(limits, NetworkLimits::download),
            rate(limits, NetworkLimits::upload),
            conditions.metered,
            conditions.low_battery,
            conditions.paused,
            conditions.switching,
            context.build.bits(),
            context.driver.bits(),
            context.probe.bits(),
            context.source.bits(),
            context.user.bits(),
            codec::privacy(context.privacy),
            context.output_authorized,
            codec::decision(&effective),
            record.overlap.capabilities().bits(),
            overlap.map(NetworkLimits::connections),
            rate(overlap, NetworkLimits::download),
            rate(overlap, NetworkLimits::upload),
            stage,
            prepared,
            physical.capabilities().bits(),
            budgets.map(NetworkLimits::connections),
            rate(budgets, NetworkLimits::download),
            rate(budgets, NetworkLimits::upload),
            effective.settings().capabilities().bits(),
            effective.explicit_peer_denial().is_none(),
            action.policy.budget_shares().get(),
            limits.map(NetworkLimits::requested_connections),
        ],
    )?;
    if changed != 1 {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}

pub(super) fn apply(db: &Connection, first: bool, record: &NetworkRecord) -> Result<()> {
    let action = &record.action;
    let sql = match record.phase {
        NetworkPhase::Pending if first => {
            // A restored binding may participate again, but neither the
            // old issuance nor a publication proof crosses that boundary.
            db.execute(
                "DELETE FROM network_sessions WHERE binding_id=?1 AND store_epoch!=?2",
                params![action.binding.id.get(), action.history.epoch.get()],
            )?;
            issue(db, "origin", INSERT, record)?;
            return issue(db, "latest", INSERT, record);
        }
        NetworkPhase::Pending => return issue(db, "latest", ADVANCE, record),
        NetworkPhase::Confirmed => {
            "UPDATE network_sessions SET phase='confirmed'
             WHERE binding_id=?1 AND slot='latest' AND store_epoch=?2
               AND sequence=?3 AND phase IN ('pending','unverified')"
        }
        NetworkPhase::Unverified => {
            "UPDATE network_sessions
             SET phase='unverified',overlap_mask=0,overlap_connections=NULL,
                 overlap_download=NULL,overlap_upload=NULL
             WHERE binding_id=?1 AND slot='latest' AND store_epoch=?2
               AND sequence=?3 AND (phase='confirmed' OR (phase='pending' AND overlap_mask!=0))"
        }
    };
    let changed = db.execute(
        sql,
        params![
            action.binding.id.get(),
            action.history.epoch.get(),
            action.sequence.get()
        ],
    )?;
    if changed != 1 {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}
