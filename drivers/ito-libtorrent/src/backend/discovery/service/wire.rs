//! Native grants stay with the UDP owner. A lookup retry must return the
//! same grant, and a withdrawal must name the original session and serial.

use super::{DiscoveryReply, IpAddr, NativeError, SocketAddr, Topic};
use ito_lt_sys::{DiscoverySession, LookupGrant};
use std::collections::BTreeMap;

pub(super) type NativeResult<T> = std::result::Result<T, NativeError>;

pub(super) trait Wire: Send {
    fn ready(&self) -> NativeResult<bool>;
    fn lookup(&mut self, topic: Topic) -> NativeResult<()>;
    fn poll(&mut self) -> NativeResult<Option<DiscoveryReply>>;
    fn release(&mut self, topic: Topic) -> NativeResult<()>;
    fn close(self: Box<Self>) -> NativeResult<()>;
}

struct Native {
    session: DiscoverySession,
    grants: BTreeMap<Topic, LookupGrant>,
}

pub(super) fn open(local: IpAddr, nodes: &[SocketAddr]) -> NativeResult<Box<dyn Wire>> {
    Ok(Box::new(Native {
        session: DiscoverySession::new(local, nodes, true)?,
        grants: BTreeMap::new(),
    }))
}

impl Wire for Native {
    fn ready(&self) -> NativeResult<bool> {
        let status = self.session.status()?;
        if !status.running || status.lost || !status.read_only || status.port < 1024 {
            return Err(NativeError::Failed);
        }
        Ok(status.bootstrapped)
    }

    fn lookup(&mut self, topic: Topic) -> NativeResult<()> {
        let grant = self.session.lookup(topic)?;
        if self
            .grants
            .insert(topic, grant)
            .is_some_and(|prior| prior != grant)
        {
            return Err(NativeError::Protocol);
        }
        Ok(())
    }

    fn poll(&mut self) -> NativeResult<Option<DiscoveryReply>> {
        self.session.poll()
    }

    fn release(&mut self, topic: Topic) -> NativeResult<()> {
        let grant = self.grants.remove(&topic).ok_or(NativeError::Protocol)?;
        self.session.release(grant)
    }

    fn close(self: Box<Self>) -> NativeResult<()> {
        self.session.close()
    }
}
