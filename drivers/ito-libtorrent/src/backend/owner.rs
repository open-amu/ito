//! A reservation can produce one binding. Retirement preserves the exact
//! creation evidence, even after all native and descriptor resources are gone.

use super::{
    DriverError, Result,
    attachment::Attachment,
    delivery::{Registration, reject},
    transfer::{Live, Retirement, Sealed},
};
use ito_domain::{Binding, BindingId, CreateAttempt, Download};
use ito_ports::{delivery::CreateEvidence, files::ManagedWrite};

pub(super) struct Lifetime<W: ManagedWrite>(Stage<W>);

enum Stage<W: ManagedWrite> {
    Registered(Registration),
    Bound(Binding, Attachment<W>),
    Retiring(Binding, Retirement),
    Retired(CreateEvidence, Result<()>),
}

impl<W: ManagedWrite> Lifetime<W> {
    pub(super) fn registered_for(
        &self,
        download: Download,
        manifest: Option<ito_domain::ManifestId>,
    ) -> bool {
        matches!(&self.0, Stage::Registered(slot) if slot.matches(download, manifest))
    }

    pub(super) fn new(registration: Registration) -> Self {
        Self(Stage::Registered(registration))
    }

    fn evidence(&self, attempt: CreateAttempt) -> Option<CreateEvidence> {
        let evidence = match self.0 {
            Stage::Registered(_) => return None,
            Stage::Bound(binding, _) | Stage::Retiring(binding, _) => {
                CreateEvidence::Bound(binding)
            }
            Stage::Retired(evidence, _) => evidence,
        };
        (evidence.attempt() == attempt).then_some(evidence)
    }

    pub(super) fn inventory(&self, attempt: CreateAttempt) -> CreateEvidence {
        self.evidence(attempt)
            .unwrap_or(CreateEvidence::OutcomeUnknown(attempt))
    }

    pub(super) fn unmanaged(&self, attempt: CreateAttempt) -> CreateEvidence {
        self.evidence(attempt).unwrap_or_else(|| reject(attempt))
    }

    pub(super) fn bind(
        &mut self,
        attempt: CreateAttempt,
        download: Download,
        boundary: Option<usize>,
        writer: W,
    ) -> CreateEvidence {
        let fallback = CreateEvidence::OutcomeUnknown(attempt);
        let previous = std::mem::replace(
            &mut self.0,
            Stage::Retired(fallback, Err(DriverError::Native)),
        );
        let config = match previous {
            Stage::Registered(config) => config,
            Stage::Bound(binding, _) | Stage::Retiring(binding, _) => {
                self.0 = previous;
                let _ = writer.close();
                return if binding.attempt == attempt {
                    CreateEvidence::Bound(binding)
                } else {
                    reject(attempt)
                };
            }
            Stage::Retired(evidence, _) => {
                self.0 = previous;
                let _ = writer.close();
                return if evidence.attempt() == attempt {
                    evidence
                } else {
                    reject(attempt)
                };
            }
        };
        // One binding per execution keeps its ID unique across restarts.
        let Some(binding_id) = BindingId::new(attempt.execution.id.get()) else {
            let _ = writer.close();
            return fallback;
        };
        self.0 = match config.attach(download, boundary, writer) {
            Ok(live) => Stage::Bound(
                Binding {
                    attempt,
                    id: binding_id,
                },
                live,
            ),
            Err(DriverError::Invalid | DriverError::Unauthorized) => {
                Stage::Retired(reject(attempt), Ok(()))
            }
            Err(error) => Stage::Retired(fallback, Err(error)),
        };
        self.inventory(attempt)
    }

    pub(super) fn owns(&self, binding: Binding) -> bool {
        matches!(self.0, Stage::Bound(current, _) if current == binding)
    }

    /// Poll only an existing listener or an outstanding deletion. Neither a
    /// transient wait nor an inhibited route can terminate the owner before
    /// it has answered a stop. Retirement reports any unconfirmed cleanup.
    pub(super) fn service_listener(&mut self, closing: bool) -> bool {
        let Stage::Bound(_, Attachment::Ready(live)) = &mut self.0 else {
            return false;
        };
        if live.listener_active() {
            if closing {
                let _ = live.withdraw_transport();
            } else {
                // The listener checks its deadline and inhibits its route
                // on failure. A pending deletion still needs another turn.
                let _ = live.advance_listener();
            }
        }
        live.listener_active()
    }

    /// The bound transfer, if its layout is known.
    pub(super) fn ready(&mut self) -> Option<&mut Live<W>> {
        match &mut self.0 {
            Stage::Bound(_, Attachment::Ready(live)) => Some(&mut **live),
            Stage::Registered(_) | Stage::Bound(..) | Stage::Retiring(..) | Stage::Retired(..) => {
                None
            }
        }
    }

    pub(super) fn access(&mut self, binding: Binding) -> Result<&mut Live<W>> {
        self.attachment(binding)?.ready()
    }

    pub(super) fn attachment(&mut self, binding: Binding) -> Result<&mut Attachment<W>> {
        match &mut self.0 {
            Stage::Bound(current, live) if *current == binding => Ok(live),
            Stage::Retiring(current, _) | Stage::Retired(CreateEvidence::Bound(current), _)
                if *current == binding =>
            {
                Err(DriverError::Closed)
            }
            Stage::Bound(..) | Stage::Retiring(..) | Stage::Retired(..) | Stage::Registered(_) => {
                Err(DriverError::Unauthorized)
            }
        }
    }

    pub(super) fn stop(&mut self, binding: Binding) -> Result<()> {
        self.seal(binding, Sealed::confirm)?.confirm()
    }

    pub(super) fn stop_writes(&mut self, binding: Binding) -> Result<usize> {
        Ok(self.seal(binding, Sealed::confirm_stop)?.writers)
    }

    pub(super) fn retire_unsealed(&mut self, binding: Binding) -> Result<()> {
        self.seal(binding, Sealed::confirm_stop)?.confirm_stop()
    }

    fn seal(&mut self, binding: Binding, confirm: fn(Sealed) -> Result<()>) -> Result<Sealed> {
        let evidence = CreateEvidence::Bound(binding);
        if self.owns(binding) {
            let retired = Stage::Retired(evidence, Err(DriverError::Native));
            let Stage::Bound(_, live) = std::mem::replace(&mut self.0, retired) else {
                return Err(DriverError::Closed);
            };
            self.0 = Stage::Retiring(binding, live.retire());
        }
        let Stage::Retiring(current, retirement) = &mut self.0 else {
            return Err(DriverError::Unauthorized);
        };
        if *current != binding {
            return Err(DriverError::Unauthorized);
        }
        let result = retirement.poll().ok_or(DriverError::Pending)?;
        self.0 = Stage::Retired(evidence, result.and_then(confirm));
        result
    }

    pub(super) fn close(self) -> Result<()> {
        match self.0 {
            Stage::Registered(registration) => registration.close(),
            Stage::Retired(_, result) => result,
            Stage::Bound(_, live) => live.retire().finish(),
            Stage::Retiring(_, retirement) => retirement.finish(),
        }
    }
}
