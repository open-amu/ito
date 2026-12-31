//! A closed overlap that is about to activate still belongs to the old
//! endpoint. Only a final closed decision can select a new endpoint.

use super::{Libtorrent, ManagedWrite, NetworkAction, NetworkSettings, Result};
use crate::backend::{DriverError, ListenerConfig, listener::ListenerSlot};
use ito_ports::network::NetworkConnections;

impl<W: ManagedWrite> super::Live<W> {
    // Motion and selection change the authority behind a closed decision.
    // Resuming must not revive a reply issued while the writer was paused.
    pub(in crate::backend) fn retire_listener_choice(&mut self) {
        self.route.retire_replacement();
    }
}

impl<W: ManagedWrite> Libtorrent<W> {
    /// Select the initial endpoint before dispatch. No port is bound.
    /// After dispatch use [Self::replace_listener] on a confirmed closure.
    pub fn with_listener(mut self, config: ListenerConfig) -> Result<Self> {
        if !self.mode.tracked()
            || self.proxy.is_some()
            || self.listener.current().is_some()
            || !self.registering()?
        {
            return Err(DriverError::Unauthorized);
        }
        self.listener = ListenerSlot::initial(config);
        Ok(self)
    }

    /// Select or remove the endpoint for a later grant without replacing
    /// the writer or touching its files. Supply the current closed action
    /// after inspection and store confirmation. The owner checks local
    /// evidence again. A pending activation, mere inhibition or an
    /// unconfirmed gateway release cannot authorize a change.
    ///
    /// The same closure can repeat the same choice only. On a conflict
    /// obtain a fresh closed decision. On Pending, inspect again. A new
    /// network preparation and activation are still required to listen.
    pub fn replace_listener(
        &self,
        closed: &NetworkAction,
        config: Option<ListenerConfig>,
    ) -> Result<()> {
        if !self.mode.tracked()
            || self.proxy.is_some()
            || closed.settings() != NetworkSettings::CLOSED
            || !closed.within_session_budget()
            || closed.needs_activation()
        {
            return Err(DriverError::Unauthorized);
        }
        let mode = self.mode;
        let slot = self.listener.clone();
        let closed = closed.clone();
        self.call(move |owner| {
            if !owner.allows_transport() {
                return Err(DriverError::Unauthorized);
            }
            let shutdown = owner.shutdown.clone();
            let live = owner.transport(&closed).ok_or(DriverError::Unauthorized)?;
            if !live.has_selection() || !live.route.allows_replacement(&closed) {
                return Err(DriverError::Unauthorized);
            }
            // A dead native owner can still acknowledge withdrawal. Check
            // liveness without pumping the picker or requesting a disk read.
            if live.measure(mode)? != (NetworkSettings::CLOSED, NetworkConnections::default()) {
                return Err(DriverError::Native);
            }
            if live.read_pause()? {
                return Err(DriverError::Unauthorized);
            }
            if slot.publish(&shutdown, closed.sequence, config)? {
                live.cooldown.endpoint_changed();
            }
            Ok(())
        })?
    }
}
