//! The same admission and shutdown fences protect all managed creates.
//! Prepare the private directory only after replay and ownership checks.

use ito_engine::{PlanError, plan_create};
use ito_ports::{
    acceptance::{Admission, Assignment, Command, Create, Receipt, Request},
    files::{FileIdentity, FileRoot, FileStore, Manifest, Target},
    sources::MetainfoBytes,
    store::{CommitPlan, StoreFailure},
};

use super::{Files, group_bytes};
use crate::ServiceError;

impl<S: FileStore, F: FileRoot> Files<'_, S, F> {
    /// Authenticate before preparing files. Ordered names and roles are
    /// replay inputs. Resolve unknown outcomes with the original request.
    /// Records deliberate absence. For torrents use [Self::create_with_metainfo].
    pub fn create(&self, request: Request, targets: &[Target]) -> Result<Receipt, ServiceError> {
        self.admit(request, targets, None)
    }

    /// Accept a trusted routing-free envelope with this task. Reuse the
    /// same request and content identity after an uncertain outcome.
    pub fn create_with_metainfo(
        &self,
        request: Request,
        targets: &[Target],
        metainfo: &MetainfoBytes,
    ) -> Result<Receipt, ServiceError> {
        self.admit(request, targets, Some(metainfo))
    }

    fn admit(
        &self,
        request: Request,
        targets: &[Target],
        metainfo: Option<&MetainfoBytes>,
    ) -> Result<Receipt, ServiceError> {
        self.with_targets(request.clone(), targets, 0, metainfo, |command, root| {
            let admission = self.store.prepare_files(
                request.clone(),
                root,
                targets.to_vec(),
                metainfo.map(MetainfoBytes::content_id),
            )?;
            if let Admission::Replay(receipt) = admission {
                return Ok(receipt);
            }
            let plan = self.plan(command, admission)?;
            let manifest = self.prepare_manifest(targets, root)?;
            Ok(self
                .store
                .commit_files(request, plan, manifest, metainfo.cloned())?)
        })
    }

    pub(super) fn with_targets<E: From<StoreFailure>>(
        &self,
        request: Request,
        targets: &[Target],
        extra: usize,
        metainfo: Option<&MetainfoBytes>,
        accept: impl FnOnce(Create, FileIdentity) -> Result<Receipt, E>,
    ) -> Result<Receipt, E> {
        let Command::Create(command) = request.command else {
            return Err(StoreFailure::InvalidPlan.into());
        };
        if request.scope.history() != self.history || self.root.profile() != self.history.profile {
            return Err(StoreFailure::Unauthorized.into());
        }
        let bytes = group_bytes(targets.len())?
            .checked_mul(2)
            .and_then(|files| files.checked_add(extra))
            .ok_or(StoreFailure::OutOfRange)?;
        for entry in targets {
            entry.check()?;
        }
        let _permit = self.scheduler.request(&request, bytes)?;
        let _metainfo = metainfo
            // The caller owns the names and the envelope. Share one set
            // through admission, exclusive with any other bulk read.
            .map(|value| {
                self.scheduler.metainfo(if value.names().is_some() {
                    ito_ports::sources::MAX_METAINFO_BYTES
                } else {
                    value.bytes().len()
                })
            })
            .transpose()?;
        let _admission = self.scheduler.begin_admission()?;
        // A newer name policy can reject an already accepted group. Probe
        // read-only before preparation can reserve identities. A hit still
        // needs the normal root, ordered targets and source replay checks.
        match self.root.check_targets(targets) {
            Ok(()) => {}
            Err(
                StoreFailure::Unauthorized | StoreFailure::InvalidPlan | StoreFailure::OutOfRange,
            ) if self
                .store
                .receipt(request.scope, command.request)?
                .is_some() => {}
            Err(error) => return Err(error.into()),
        }
        accept(command, self.root.identity()?)
    }

    pub(super) fn plan(
        &self,
        command: Create,
        admission: Admission,
    ) -> Result<CommitPlan, ServiceError> {
        match admission {
            Admission::Occupied(output) if output == command.download.output => {
                Err(PlanError::OutputOccupied.into())
            }
            Admission::Create {
                task,
                execution,
                claim,
            } => {
                let assignment = Assignment {
                    task,
                    execution,
                    session: self.sessions.assign(self.history, task)?,
                };
                Ok(plan_create(command, assignment, None, claim)?)
            }
            _ => Err(StoreFailure::InvalidPlan.into()),
        }
    }

    pub(super) fn prepare_manifest(
        &self,
        targets: &[Target],
        root: FileIdentity,
    ) -> Result<Manifest, StoreFailure> {
        let manifest = self.root.prepare(targets)?;
        manifest.check()?;
        if manifest.root != root || manifest.artifacts.iter().map(|a| &a.target).ne(targets) {
            return Err(StoreFailure::InvalidPlan);
        }
        Ok(manifest)
    }
}
