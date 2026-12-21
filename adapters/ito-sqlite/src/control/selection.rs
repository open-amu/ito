//! A borrowed lease spans the whole commit. Compare every payload with the
//! same version under the writer lock before reserving the only send right.

use ito_domain::{Binding, Selection, SelectionKey};
use ito_ports::{
    control::{Action, ActionKind, Proposal, SelectionControlStore},
    files::{Manifest, Payload, PayloadLease, PayloadRoot},
    store::{History, StoreFailure},
};

use super::verify_action;
use crate::{SqliteStore, StoreError, selection};

impl SelectionControlStore for SqliteStore {
    fn selection_files(
        &self,
        history: History,
        binding: Binding,
        key: SelectionKey,
    ) -> Result<(Selection, Manifest, Vec<Payload>), StoreFailure> {
        self.read(|db| {
            if verify_action(db, history, binding)?.kind() != ActionKind::Select(key) {
                return Err(StoreError::StalePlan);
            }
            selection::files(db, binding, key)
        })
        .map_err(Into::into)
    }

    fn reject_unpinned(&self, history: History, proposal: Proposal) -> Result<(), StoreFailure> {
        let ActionKind::Select(key) = proposal.kind() else {
            return Err(StoreFailure::InvalidPlan);
        };
        self.writer
            .transact(move |db| {
                let binding = proposal.binding();
                // Another sender can acquire a grant without advancing revision.
                if verify_action(db, history, binding)? != proposal {
                    return Err(StoreError::StalePlan);
                }
                crate::commit::selection_unpinned(db, binding, key)
            })
            .map_err(Into::into)
    }

    fn begin_selection<F: PayloadRoot>(
        &self,
        history: History,
        proposal: Proposal,
        lease: &PayloadLease<F>,
    ) -> Result<Action, StoreFailure> {
        let ActionKind::Select(_) = proposal.kind() else {
            return Err(StoreFailure::InvalidPlan);
        };
        let (profile, base, payloads) = lease.verified();
        if profile != history.profile {
            return Err(StoreFailure::Unauthorized);
        }
        self.grant_control(history, proposal, Some((base.clone(), payloads.to_vec())))
    }
}
