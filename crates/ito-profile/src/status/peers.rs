//! Only an authorized caller can receive peer identities. Keep them
//! out of status reports, subscriptions and the durable projection.

#[cfg(test)]
mod tests;

use crate::{
    Desired, Driver, NetworkSettings, ProfileClient, ProfileError, Task, TaskId,
    coordinator::Report,
    session::{Local, RouteFact},
};
use ito_libtorrent::{ConnectedPeer, DriverError};
use ito_ports::{
    network::{NetworkAction, NetworkSessionStore},
    session::DriverSession,
};

impl ProfileClient {
    /// Inspect completed handshakes for one visible transfer, up to its
    /// current connection limit. An inactive or superseded route yields
    /// an empty list. Discard the result when leaving the task. Addresses
    /// are sensitive and client names are untrusted display text.
    pub fn connected_peers(&self, task: TaskId) -> Result<Vec<ConnectedPeer>, ProfileError> {
        self.shared.call(|| {
            sample(self, task, |driver, current, action| {
                driver.connected_peers(current, Some(action))
            })
        })
    }
}

fn sample(
    client: &ProfileClient,
    id: TaskId,
    read: impl FnOnce(&Driver, &Task, &NetworkAction) -> Result<Vec<ConnectedPeer>, DriverError>,
) -> Result<Vec<ConnectedPeer>, ProfileError> {
    // Check scope even before a busy edit could disclose a hidden task.
    let task = client.task(id)?;
    let shared = &client.shared;
    let _edit = shared.exclusive(id)?;
    let Some(action) = current(client, &task)? else {
        shared.ensure_open()?;
        return Ok(Vec::new());
    };
    let rows = shared.playback.with_driver(id, |driver| {
        if driver.session() != task.execution().session {
            return Ok(Vec::new());
        }
        shared.ensure_open()?;
        let result = read(driver, &task, &action);
        // Policy, the profile-wide publication barrier and caller grants
        // can change independently of this task edit. Never reuse a page
        // across a different sequence, even with identical settings.
        shared.ensure_open()?;
        let latest = current(client, &task)?;
        let authorized = client.task(id)?;
        if latest.as_ref() != Some(&action)
            || authorized.execution() != task.execution()
            || authorized.control_version() != task.control_version()
            || authorized.confirmed_selection() != task.confirmed_selection()
        {
            return Ok(Vec::new());
        }
        let rows = match result {
            Ok(rows) => rows,
            Err(DriverError::Pending | DriverError::Closed | DriverError::Unauthorized) => {
                return Ok(Vec::new());
            }
            Err(error) => return Err(error.into()),
        };
        if action
            .settings()
            .limits()
            .is_none_or(|limit| rows.len() > limit.connections() as usize)
        {
            return Err(DriverError::Native.into());
        }
        Ok(rows)
    })?;
    shared.ensure_open()?;
    Ok(rows.unwrap_or_default())
}

fn current(client: &ProfileClient, task: &Task) -> Result<Option<NetworkAction>, ProfileError> {
    let shared = &client.shared;
    let Some(selection) = task.confirmed_selection() else {
        return Ok(None);
    };
    let Some(binding) = task
        .writers()
        .bindings()
        .find(|&binding| task.check_capture(binding, selection, false).is_ok())
    else {
        return Ok(None);
    };
    let Report::Live(hold, RouteFact::Active(_), observation) = shared.parking.get(task) else {
        return Ok(None);
    };
    if hold.full()
        || hold.local() == Local::Files
        || observation.pending
        || observation.execution != task.execution().id
        || task.desired() != Desired::Run
        || task.rechecking()
        || task.recheck_requested()
    {
        return Ok(None);
    }
    let history = client.scope().history();
    let snapshot = shared.store.session_snapshot(history, binding)?;
    let Some(record) = &snapshot.status.latest else {
        return Ok(None);
    };
    let action = &record.action;
    let live = &snapshot.facts.task;
    if action.history != history
        || action.binding != binding
        || action.policy != snapshot.policy
        || action.control_version != task.control_version()
        || action.needs_activation()
        || action.settings() == NetworkSettings::CLOSED
        || !action.permitted(&snapshot.facts)
        || !snapshot.status.covers(action)
        || live.rechecking()
        || live.recheck_requested()
        || live.check_capture(binding, selection, false).is_err()
    {
        return Ok(None);
    }
    // A committed setting may still be awaiting publication in this open.
    // Never keep either configuration guard across the physical query.
    let _publication = shared.configuring()?;
    let confirmed = shared.network.lock().map_err(|_| ProfileError::Thread)?;
    Ok(confirmed
        .as_ref()
        .filter(|policy| policy.history() == history && policy.policy() == &action.policy)
        .map(|_| action.clone()))
}
