//! A lost response can hide either installed priorities or a refusal.
//! Only a successful change may replace the previous writer's handles.

#[path = "driver/pieces.rs"]
mod pieces;

use ito_domain::{Binding, BindingId, CreateAttempt, Download, Selection, Session};
use ito_fs::{PayloadHandle, WriteHandle};
use ito_ports::{
    control::{
        Action, ActionKind, Child, ControlDriver, Outcome, Report, SelectionDriver, StopPageRequest,
    },
    delivery::{CreateDriver, CreateEvidence, InventoryRetry},
    files::{FileId, ManagedDriver, Manifest},
    session::DriverSession,
    store::StoreFailure,
};
use std::cell::{Cell, RefCell};

pub(super) struct Driver {
    session: Session,
    lifetime: BindingId,
    writer: RefCell<Option<WriteHandle>>,
    pub(super) failed_site: Cell<Option<ito_ports::network::TrackerSlot>>,
    pub(super) private_tracker: Cell<Option<ito_ports::network::TrackerSlot>>,
    pub(super) peers: Cell<usize>,
    pub(super) connected: Cell<bool>,
    pub(super) tracker_port: Cell<Option<std::num::NonZeroU16>>,
    pub(super) drift: Cell<bool>,
    pub(super) inhibited: Cell<bool>,
    pub(super) sends: Cell<usize>,
    pub(super) inspections: Cell<usize>,
    pub(super) response: RefCell<Option<Outcome>>,
    pub(super) lose_reply: Cell<bool>,
    pub(super) last: RefCell<Option<Report>>,
}

impl Driver {
    pub(super) fn new(session: Session) -> Self {
        Self::with_writer(session, BindingId::new(9).expect("first writer"))
    }

    pub(super) fn with_writer(session: Session, lifetime: BindingId) -> Self {
        Self {
            session,
            lifetime,
            writer: RefCell::default(),
            failed_site: Cell::default(),
            private_tracker: Cell::default(),
            peers: Cell::default(),
            connected: Cell::default(),
            tracker_port: Cell::default(),
            drift: Cell::default(),
            inhibited: Cell::default(),
            sends: Cell::default(),
            inspections: Cell::default(),
            response: RefCell::default(),
            lose_reply: Cell::default(),
            last: RefCell::default(),
        }
    }
    pub(super) fn custody(&self) -> ito_ports::recovery::PayloadCustody {
        use ito_ports::recovery::PayloadCustody;
        if self.writer.borrow().as_ref().expect("owner").has_payloads() {
            PayloadCustody::Retained
        } else {
            PayloadCustody::Detached
        }
    }

    pub(super) fn retire(&self) {
        self.writer.take().expect("owned").close().expect("flush");
    }

    pub(super) fn fence(&self) {
        self.writer
            .borrow_mut()
            .as_mut()
            .expect("owner")
            .detach_payloads()
            .expect("drain");
    }

    pub(super) fn probe(&self, file_id: FileId) -> Result<(), StoreFailure> {
        self.writer
            .borrow_mut()
            .as_mut()
            .expect("owner")
            .write_payload(file_id, &[])
    }

    pub(super) fn report(&self) -> Report {
        self.last.borrow().clone().expect("sent")
    }
}

impl DriverSession for Driver {
    fn session(&self) -> Session {
        self.session
    }
}
impl CreateDriver for Driver {
    fn create(&self, _: CreateAttempt, _: Download) -> CreateEvidence {
        panic!("no base handle")
    }
    fn inventory(&self, _: CreateAttempt) -> Result<CreateEvidence, InventoryRetry> {
        panic!("bound")
    }
}
impl ManagedDriver<WriteHandle> for Driver {
    fn content_id(&self) -> Option<ito_ports::sources::ContentId> {
        None
    }

    fn create_files(
        &self,
        attempt: CreateAttempt,
        _: Download,
        manifest: &Manifest,
        handle: WriteHandle,
    ) -> CreateEvidence {
        assert_eq!(manifest.artifacts.len(), 2);
        assert!(self.writer.replace(Some(handle)).is_none());
        CreateEvidence::Bound(Binding {
            attempt,
            id: self.lifetime,
        })
    }
}
impl SelectionDriver<PayloadHandle> for Driver {
    fn select(&self, action: Action, choice: &Selection, handle: PayloadHandle) -> Report {
        assert_eq!(action.kind, ActionKind::Select(choice.key()));
        self.sends.set(self.sends.get() + 1);
        let response = self.response.take();
        let exact = match &response {
            Some(refusal @ (Outcome::NotApplied | Outcome::PauseRequired)) => {
                handle.close().expect("decline unused pins");
                refusal.clone()
            }
            Some(Outcome::Stopping { .. }) => panic!("a selection cannot seal a stop"),
            None | Some(Outcome::Applied | Outcome::Unknown | Outcome::Selected { .. }) => {
                self.writer
                    .borrow_mut()
                    .as_mut()
                    .expect("owner")
                    .install_payloads(handle)
                    .expect("pins");
                let enabled = choice
                    .priorities(choice.manifest())
                    .expect("priority slots");
                Outcome::Selected { enabled }
            }
        };
        self.last.replace(Some(Report {
            action,
            outcome: exact.clone(),
        }));
        Report {
            action,
            outcome: if self.lose_reply.replace(false) {
                Outcome::Unknown
            } else {
                response.unwrap_or(exact)
            },
        }
    }
}

impl ControlDriver for Driver {
    fn control(&self, action: Action, _: StopPageRequest) -> Report {
        let outcome = match action.kind {
            ActionKind::Pause | ActionKind::Resume => Outcome::Applied,
            ActionKind::Stop => {
                self.retire();
                Outcome::stopping(vec![Child {
                    lifetime: action.binding.id,
                    native: std::num::NonZeroU64::MIN,
                    stopped: true,
                    closed: true,
                    detached: true,
                }])
            }
            ActionKind::Select(_) => panic!("missing selection pins"),
        };
        Report { action, outcome }
    }
    fn inspect_control(&self, action: Action, _: StopPageRequest) -> Report {
        self.inspections.set(self.inspections.get() + 1);
        let readback = self.report();
        assert_eq!(action, readback.action);
        readback
    }
}
