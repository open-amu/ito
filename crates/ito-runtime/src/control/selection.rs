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
    S: SelectionControlStore + ito_ports::files::FileStore,
    R: DriverResolver + ?Sized,
{
    /// Send one selection under the payload barrier or inspect a previously
    /// issued action for this binding. An unresolved pause can precede a
    /// selection after restart. Recheck the projection after each step.
    /// Only [Self::drive] can send a new pause, resume or stop.
    /// The driver owns the handle after dispatch. On any uncertain result use
    /// inspection only. After removal, schedule [Self::drive] for a new
    /// stop grant. If payload identity verification fails before a send,
    /// reload the projection. The store can reject the choice only while this
    /// proposal is still eligible. An unavailable registered root leaves
    /// the choice pending. On [WorkerError::PayloadPinUnavailable] back off
    /// for this selection only. On [WorkerError::SelectionReportTooLarge] correct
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
        let slots = facts.inspection_slots;
        let proposal = match plan_control(binding, facts)? {
            Work::Idle => return Ok(Progress::Idle),
            Work::Inspect { action, offset } => return self.inspect(action, offset, slots),
            Work::Dispatch(proposal) => proposal,
        };
        let ActionKind::Select(key) = proposal.kind() else {
            return Err(StoreFailure::InvalidPlan.into());
        };
        if root.profile() != self.history.profile {
            return Err(StoreFailure::Unauthorized.into());
        }
        let session = binding.attempt.execution.session;
        let header = self
            .store
            .manifest_header(self.history, binding.attempt.execution.task)?;
        let width = header.width();
        let mut permit = self
            .scheduler
            .control(session.instance, proposal.kind(), width)?;
        let _binding_turn = permit.binding_turn(binding)?;
        let driver = resolve(self.drivers, session)?;
        let _admission = self.scheduler.begin_admission()?;
        let (choice, base, payloads) = self.store.selection_files(self.history, binding, key)?;
        let input = SelectionInput::new(binding, choice)?;
        let selection = input.choice();
        if selection.manifest().slot_count() != header.slot_count
            || base.artifacts.len() != header.target_count
            || selection.key() != key
            || selection
                .files()
                .iter()
                .copied()
                .ne(payloads.iter().map(|p| p.file_id))
        {
            return Err(StoreFailure::InvalidPlan.into());
        }
        let expected = base.root;
        crate::files::verify_root(root, expected)?;
        let lease = match PayloadLease::acquire(root, base, payloads) {
            Ok(lease) => lease,
            // Scope and root are already verified. Busy and transient I/O
            // failures leave the choice untouched for a later attempt.
            Err(StoreFailure::Unauthorized) => {
                // The root can change between admission and the last
                // pin audit. A refusal requires the original root.
                crate::files::verify_root(root, expected)?;
                self.store.reject_unpinned(self.history, proposal)?;
                return Err(StoreFailure::Unauthorized.into());
            }
            Err(StoreFailure::Unavailable) => {
                return Err(WorkerError::PayloadPinUnavailable {
                    binding,
                    selection: key,
                });
            }
            Err(error) => return Err(error.into()),
        };
        let action = self.store.begin_selection(self.history, proposal, &lease)?;
        self.finish(
            action,
            driver.select(action, selection, lease.into_handle()),
            width,
        )
    }
}
