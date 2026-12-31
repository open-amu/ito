//! Every private side socket belongs to the exact listener observation
//! that authorized it. Mapping acknowledgements never authorize discovery
//! of a different topic or a replacement TCP or UDP port.

use super::{
    DriverError, Instant, ListenerConfig, LocalDiscovery, MappedPorts, MappingStatus, NatPmp,
    NetworkCapability, NetworkSettings, Result, SocketAddr, SocketAddrV4, SourcePrivacy,
};

pub(super) struct Bound {
    endpoint: SocketAddr,
    udp: Option<u16>,
    local: Option<LocalDiscovery>,
    gateway: Option<NatPmp>,
    proof: Proof,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::backend) enum Proof {
    Refused,
    Pending,
    Verified,
    Mapped(MappedPorts),
}

impl Bound {
    pub(super) fn open(
        config: &ListenerConfig,
        settings: NetworkSettings,
        privacy: SourcePrivacy,
        topic: [u8; 20],
        endpoint: SocketAddr,
        udp: Option<u16>,
    ) -> Result<Self> {
        config.authorize(settings, privacy)?;
        let caps = settings.capabilities();
        if config.endpoint() != endpoint
            || caps.contains(NetworkCapability::Utp) != udp.is_some()
            || udp.is_some_and(|port| port < 1024)
        {
            return Err(DriverError::Unauthorized);
        }
        let local = if caps.contains(NetworkCapability::LocalDiscovery) {
            let prefix = config.prefix().ok_or(DriverError::Unauthorized)?;
            let SocketAddr::V4(local) = endpoint else {
                return Err(DriverError::Unauthorized);
            };
            Some(LocalDiscovery::open(
                *local.ip(),
                prefix,
                topic,
                endpoint.port(),
                #[cfg(windows)]
                config.interface(),
            )?)
        } else {
            None
        };
        let gateway = if caps.contains(NetworkCapability::PortMapping) {
            match NatPmp::open(config.mapping(udp)?, settings) {
                Ok(mapping) => Some(mapping),
                // A local socket failure precedes even the initial query.
                Err(DriverError::Native) => None,
                Err(error) => return Err(error),
            }
        } else {
            None
        };
        Ok(Self {
            endpoint,
            udp,
            local,
            proof: if gateway.is_none() && caps.contains(NetworkCapability::PortMapping) {
                Proof::Refused
            } else {
                Proof::Pending
            },
            gateway,
        })
    }

    pub(super) fn retire(self) -> (Option<NatPmp>, Result<()>) {
        (
            self.gateway,
            self.local.map_or(Ok(()), LocalDiscovery::close),
        )
    }

    pub(super) fn inspect(
        &mut self,
        endpoint: SocketAddr,
        udp: Option<u16>,
        now: Instant,
    ) -> Result<Proof> {
        if self.proof == Proof::Refused {
            return Ok(Proof::Refused);
        }
        self.proof = Proof::Pending;
        if self.endpoint != endpoint || self.udp != udp {
            return Err(DriverError::Unauthorized);
        }
        if let Some(local) = &self.local {
            local.verify()?;
        }
        let Some(gateway) = &mut self.gateway else {
            self.proof = Proof::Verified;
            return Ok(self.proof);
        };
        match gateway.check(Some(gateway.grant()), now) {
            MappingStatus::Active(ports) => {
                self.proof = Proof::Mapped(ports);
                Ok(self.proof)
            }
            MappingStatus::Pending => Err(DriverError::Pending),
            MappingStatus::Releasing | MappingStatus::Failed => {
                self.proof = Proof::Refused;
                Ok(self.proof)
            }
            MappingStatus::Released | MappingStatus::CleanupFailed => Err(DriverError::Native),
        }
    }

    pub(super) fn discover(&mut self, topic: [u8; 20]) -> Result<Vec<SocketAddrV4>> {
        match self.proof {
            Proof::Pending => return Err(DriverError::Pending),
            Proof::Refused => return Err(DriverError::Native),
            Proof::Mapped(ports) if Instant::now() >= ports.expires() => {
                return Err(DriverError::Native);
            }
            Proof::Mapped(_) | Proof::Verified => {}
        }
        let Some(local) = &mut self.local else {
            return Ok(Vec::new());
        };
        if !local.matches(topic) {
            return Err(DriverError::Unauthorized);
        }
        local.announce()?;
        local.poll()
    }
}
