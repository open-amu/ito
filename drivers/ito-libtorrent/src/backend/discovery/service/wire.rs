//! Native grants stay with the UDP owner. A lookup retry must return the
//! same grant, and a withdrawal must name the original session and serial.

use super::{DiscoveryReply, IpAddr, NativeError, Query, SocketAddr};
use ito_lt_sys::{DiscoveryGrant, DiscoveryMode, DiscoverySession};
use std::collections::BTreeMap;

pub(super) type NativeResult<T> = std::result::Result<T, NativeError>;

pub(super) trait Wire: Send {
    fn ready(&self) -> NativeResult<bool>;
    fn issue(&mut self, query: Query) -> NativeResult<()>;
    fn poll(&mut self) -> NativeResult<Option<DiscoveryReply>>;
    fn release(&mut self, query: Query) -> NativeResult<()>;
    fn close(self: Box<Self>) -> NativeResult<()>;
}

struct Native {
    session: DiscoverySession,
    mode: DiscoveryMode,
    grants: BTreeMap<Query, DiscoveryGrant>,
}

pub(super) fn open(local: IpAddr, nodes: &[SocketAddr]) -> NativeResult<Box<dyn Wire>> {
    let mode = if ito_domain::AddressScope::classify(local) == ito_domain::AddressScope::Global {
        DiscoveryMode::Client
    } else {
        DiscoveryMode::ReadOnly
    };
    Ok(Box::new(Native {
        session: DiscoverySession::new(local, nodes, mode)?,
        mode,
        grants: BTreeMap::new(),
    }))
}

impl Wire for Native {
    fn ready(&self) -> NativeResult<bool> {
        let status = self.session.status()?;
        if !status.running || status.lost || status.mode != self.mode || status.port < 1024 {
            return Err(NativeError::Failed);
        }
        Ok(status.bootstrapped)
    }

    fn issue(&mut self, query: Query) -> NativeResult<()> {
        let grant = match query {
            (topic, None) => self.session.lookup(topic)?,
            (topic, Some(port)) => self.session.announce(topic, port.get())?,
        };
        if self
            .grants
            .insert(query, grant)
            .is_some_and(|prior| prior != grant)
        {
            return Err(NativeError::Protocol);
        }
        Ok(())
    }

    fn poll(&mut self) -> NativeResult<Option<DiscoveryReply>> {
        self.session.poll()
    }

    fn release(&mut self, query: Query) -> NativeResult<()> {
        let grant = self.grants.remove(&query).ok_or(NativeError::Protocol)?;
        self.session.release(grant)
    }

    fn close(self: Box<Self>) -> NativeResult<()> {
        self.session.close()
    }
}
