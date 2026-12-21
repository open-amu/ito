//! An issued selection takes ownership of all pins through the original
//! action. A conflicting invocation may only discard the incoming pins.

use super::super::transfer::Change;
use super::{Libtorrent, Queued};
use ito_domain::Selection;
use ito_ports::{
    control::{Action, ActionKind, Outcome, Report, SelectionDriver},
    files::{ManagedPayload, ManagedWrite},
};

impl<W: ManagedWrite> SelectionDriver<W::Payload> for Libtorrent<W> {
    fn select(&self, action: Action, selection: &Selection, pins: W::Payload) -> Report {
        let selection = selection.clone();
        let outcome = self
            .call(move |owner| {
                if !owner.accepts(action) || action.kind != ActionKind::Select(selection.key()) {
                    let _ = pins.close();
                    return Outcome::Unknown;
                }
                owner.schedule(Queued::Selection(
                    action,
                    Box::new(Change::new(selection, pins)),
                ))
            })
            .unwrap_or(Outcome::Unknown);
        Report { action, outcome }
    }
}
