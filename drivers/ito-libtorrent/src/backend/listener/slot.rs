//! A listener is an input to a future grant. Changing the input never
//! touches native sockets and consumes exactly one observed closure.

use super::{DriverError, ListenerConfig, Result};
use crate::backend::shutdown::Fence;
use ito_ports::network::NetworkSequence;
use std::sync::{Arc, Mutex, PoisonError};

/// One local snapshot per registered writer. Only construction and the
/// owner can publish. Never hold the lock across an owner or native call.
#[derive(Default, Clone)]
pub(in crate::backend) struct ListenerSlot(Arc<Mutex<Choice>>);

#[derive(Default)]
struct Choice {
    config: Option<ListenerConfig>,
    used: Option<NetworkSequence>,
}

impl ListenerSlot {
    pub(in crate::backend) fn current(&self) -> Option<ListenerConfig> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .config
            .clone()
    }

    pub(in crate::backend) fn initial(config: ListenerConfig) -> Self {
        Self(Arc::new(Mutex::new(Choice {
            config: Some(config),
            used: None,
        })))
    }

    pub(in crate::backend) fn publish(
        &self,
        shutdown: &Fence,
        closed: NetworkSequence,
        config: Option<ListenerConfig>,
    ) -> Result<bool> {
        let mut current = self.0.lock().map_err(|_| DriverError::Closed)?;
        // A shutdown request can run during physical inspection. Order
        // publication against it before releasing the snapshot to readers.
        if shutdown.fenced()
            || current
                .used
                .is_some_and(|last| last > closed || (last == closed && current.config != config))
        {
            return Err(DriverError::Unauthorized);
        }
        let changed = current.config != config;
        *current = Choice {
            config,
            used: Some(closed),
        };
        Ok(changed)
    }
}
