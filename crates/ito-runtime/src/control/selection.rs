//! A new selection transfers pinned files only after a durable send grant.
//! Lookups reuse the original action without reacquiring any physical lease.

use ito_domain::Binding;
use ito_engine::control::{Work, plan_control};
use ito_ports::{
    control::{ActionKind, Progress, SelectionControlStore, SelectionDriver},
    files::{PayloadLease, PayloadRoot, SelectionInput},
    session::DriverResolver,
    store::StoreFailure,
};

use super::{Controls, WorkerError, resolve};

impl<S, R> Controls<'_, S, R>
where
    S: SelectionControlStore,
    R: DriverResolver + ?Sized,
{
    /// Send one selection under the payload barrier or inspect its previous
    /// action. Use [Self::drive] for other controls. A different pending
    /// control returns [StoreFailure::InvalidPlan] here, never a driver call.
    /// The driver owns the handle after dispatch. On any uncertain result use
    /// inspection only. On [WorkerError::SelectionReportTooLarge] correct
    /// the readback before retrying the inspection.
    pub fn drive_selection<F: PayloadRoot>(
        &self,
        binding: Binding,
        root: &F,
    ) -> Result<Progress, WorkerError>
    where
        R::Driver: SelectionDriver<F::PayloadHandle>,
    {
        let facts = self.store.control_snapshot(self.history, binding)?;
        let proposal = match plan_control(binding, facts)? {
            Work::Idle => return Ok(Progress::Idle),
            Work::Inspect { action, offset } => match action.kind {
                ActionKind::Select(_) => return self.inspect(action, offset),
                ActionKind::Pause | ActionKind::Resume | ActionKind::Stop => {
                    return Err(StoreFailure::InvalidPlan.into());
                }
            },
            Work::Dispatch(proposal) => proposal,
        };
        let ActionKind::Select(key) = proposal.kind() else {
            return Err(StoreFailure::InvalidPlan.into());
        };
        if root.profile() != self.history.profile {
            return Err(StoreFailure::Unauthorized.into());
        }
        let session = binding.attempt.execution.session;
        let _permit = self.scheduler.control(session.instance, proposal.kind())?;
        let driver = resolve(self.drivers, session)?;
        let (choice, base, payloads) = self.store.selection_files(self.history, binding, key)?;
        let input = SelectionInput::new(binding, choice)?;
        let selection = input.choice();
        if selection.key() != key
            || selection
                .files()
                .iter()
                .copied()
                .ne(payloads.iter().map(|p| p.file_id))
        {
            return Err(StoreFailure::InvalidPlan.into());
        }
        if base.root != root.identity()? {
            return Err(StoreFailure::Unauthorized.into());
        }
        let lease = PayloadLease::acquire(root, base, payloads)?;
        let action = self.store.begin_selection(self.history, proposal, &lease)?;
        self.finish(
            action,
            driver.select(action, selection, lease.into_handle()),
        )
    }
}
