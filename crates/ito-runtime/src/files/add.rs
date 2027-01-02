//! Authentication and replay precede allocation. The original application
//! key outlives the internal window and any individual grant.

mod preparation;
use preparation::Preparation;

use super::{Files, SourceAdmissionError};
use ito_domain::{Download, OutputId, SourceId};
use ito_ports::{
    acceptance::{Admission, Command, Create, Receipt, Request, Scope, WindowId},
    files::{AddStore, FileIdentity, InitialSelection, PayloadRoot, Target},
    sources::{SourceBinding, SourceList, SourceVault},
    store::StoreFailure,
};

/// Authority for the caller to select the source vault. Both cases
/// run after authentication, under one exclusive metainfo admission.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SourceAccess {
    /// Verify an existing receipt using only its original replay key.
    Replay,
    /// Encrypt a new list at the current key version.
    Seal,
}

/// A single in-flight add. Reuse this input on bounded retries so a
/// refusal keeps its request while current. No grant is renewed.
/// After Busy the original candidate identities keep one ordinary memory
/// permit until retry or drop. No handles or file access survive the call.
///
/// ```
/// use ito_runtime::AddInput;
/// fn own(_: AddInput<'_>) {}
/// ```
/// ```compile_fail
/// use ito_runtime::AddInput;
/// fn clear(input: &mut AddInput<'_>) { input.window = None; }
/// ```
pub struct AddInput<'a> {
    scope: Scope,
    initial: InitialSelection,
    sources: &'a SourceList,
    window: Option<WindowId>,
    prepared: Option<Preparation>,
}

impl<'a> AddInput<'a> {
    /// The caller owns the immutable discovery list until the call ends.
    pub fn new(scope: Scope, initial: InitialSelection, sources: &'a SourceList) -> Self {
        Self {
            scope,
            initial,
            sources,
            window: None,
            prepared: None,
        }
    }

    fn request(&mut self, store: &impl AddStore) -> Result<Request, StoreFailure> {
        let window = store.add_window(self.scope, self.window)?;
        let key = window.request_id()?;
        let request = Request {
            scope: self.scope,
            window,
            command: Command::Create(Create {
                request: key,
                download: Download {
                    source: SourceId::new(key.get()).ok_or(StoreFailure::OutOfRange)?,
                    output: OutputId::new(key.get()).ok_or(StoreFailure::OutOfRange)?,
                },
            }),
        };
        self.window = Some(window);
        Ok(request)
    }
}

impl<S: AddStore, F: PayloadRoot> Files<'_, S, F> {
    /// Accept the original choice, encrypted sources and output together.
    /// The sole metainfo workspace serializes preparations in one profile.
    /// Keep the same input on Busy. Drop the input to cancel any retry.
    /// Unknown outcomes need the original key and immutable options.
    /// No provider is requested for an empty list. Select a write version
    /// only after reservation, while concurrent rotation is excluded.
    pub fn add<V: SourceVault>(
        &self,
        input: &mut AddInput<'_>,
        vault: impl FnOnce(SourceAccess) -> Result<V, SourceAdmissionError>,
    ) -> Result<Receipt, SourceAdmissionError> {
        let result = self.try_add(input, vault);
        if result != Err(StoreFailure::Busy.into()) {
            input.prepared = None;
        }
        result
    }

    fn try_add<V: SourceVault>(
        &self,
        input: &mut AddInput<'_>,
        vault: impl FnOnce(SourceAccess) -> Result<V, SourceAdmissionError>,
    ) -> Result<Receipt, SourceAdmissionError> {
        if input.scope.history() != self.history || input.scope.profile != self.root.profile() {
            return Err(StoreFailure::Unauthorized.into());
        }
        let targets = &preparation::targets()[..];
        let permit = input.reserve(self.scheduler, targets)?;
        let _admission = self.scheduler.admit_metainfo()?;
        input.initial.check()?;
        let root = self.root.identity()?;
        let sourced = !input.sources.entries().is_empty();
        let open = |access| sourced.then(|| vault(access)).transpose();
        if let Some((receipt, owner)) =
            self.store
                .added(input.scope, root, targets, &input.initial, sourced)?
        {
            if let Some(reader) = open(SourceAccess::Replay)? {
                self.verify(input, receipt, owner, &reader)?;
            }
            return Ok(receipt);
        }
        self.root.check_targets(targets)?;
        let request = input.request(self.store)?;
        let Command::Create(command) = request.command else {
            return Err(StoreFailure::InvalidPlan.into());
        };
        let content = Some(input.initial.metainfo.content_id());
        let reserve = || match sourced {
            false => self
                .store
                .prepare_files(request.clone(), root, targets.to_vec(), content),
            true => {
                self.store
                    .prepare_sourced_files(request.clone(), root, targets.to_vec(), content)
            }
        };
        let reserved = reserve()?;
        if matches!(reserved, Admission::Replay(_)) {
            let reader = open(SourceAccess::Replay)?;
            let vault = reader.as_ref().map(|v| v as &dyn SourceVault);
            return self
                .original(input, root, targets, vault)?
                .ok_or_else(|| StoreFailure::RequestConflict.into());
        }
        let plan = self.plan(command, reserved)?;
        let writer = open(SourceAccess::Seal)?;
        let vault = writer.as_ref().map(|v| v as &dyn SourceVault);
        let sealed = if let Some(vault) = vault {
            let owner = SourceBinding {
                profile: self.history.profile,
                task: plan.next().execution().task,
                source: command.download.source,
            };
            let tag = vault.tag(owner, input.sources)?;
            let sealed = self.sources(vault).seal(owner, input.sources, tag)?;
            // A prompt can outlive a grant, request window or reservation.
            if let Some(receipt) = self.original(input, root, targets, Some(vault))? {
                return Ok(receipt);
            }
            if self.plan(command, reserve()?)? != plan {
                return Err(StoreFailure::StalePlan.into());
            }
            Some(sealed)
        } else {
            None
        };
        if let Some(permit) = permit {
            let base = self.prepare_manifest(targets, root)?;
            input.prepared = Some(Preparation::new(base, permit));
        }
        let stage = input.prepared.as_mut().ok_or(StoreFailure::InvalidPlan)?;
        if stage.base.root != root {
            return Err(StoreFailure::Unauthorized.into());
        }
        let guard = self.root.guard_payloads(&stage.base)?;
        // The grant or reserved identity may have changed while opening
        // the private container. Recheck before creating a visible file.
        if self.plan(command, reserve()?)? != plan {
            return Err(StoreFailure::StalePlan.into());
        }
        let plan = plan.with_initial(input.initial.clone())?;
        let lease = stage.pin(self.root, &input.initial)?;
        let result = self.store.commit_add(request, plan, sealed, &lease);
        drop(lease);
        drop(guard);
        match result {
            Ok(receipt) => Ok(receipt),
            Err(error @ (StoreFailure::OutcomeUnknown | StoreFailure::RequestConflict)) => {
                match self.original(input, root, targets, vault) {
                    Ok(Some(receipt)) => Ok(receipt),
                    _ => Err(error.into()),
                }
            }
            Err(error) => Err(error.into()),
        }
    }

    fn original(
        &self,
        input: &AddInput<'_>,
        root: FileIdentity,
        targets: &[Target],
        vault: Option<&dyn SourceVault>,
    ) -> Result<Option<Receipt>, SourceAdmissionError> {
        let Some((receipt, owner)) =
            self.store
                .added(input.scope, root, targets, &input.initial, vault.is_some())?
        else {
            return Ok(None);
        };
        if let Some(vault) = vault {
            self.verify(input, receipt, owner, vault)?;
        }
        Ok(Some(receipt))
    }

    fn verify(
        &self,
        input: &AddInput<'_>,
        receipt: Receipt,
        owner: SourceBinding,
        vault: &dyn SourceVault,
    ) -> Result<(), SourceAdmissionError> {
        let tag = vault.tag(owner, input.sources)?;
        self.sources(vault)
            .replay(input.scope, receipt, input.sources, owner, tag)?;
        Ok(())
    }
}
