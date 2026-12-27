//! The surviving writer keeps its own record of the effect. An unavailable
//! readback, bare acceptance or a partial vector cannot open the barrier.

use std::{
    cell::{Cell, RefCell},
    num::NonZeroU64,
};

use ito_domain::{CreateAttempt, Download, FileId, Selection, SelectionKey, Session};
use ito_fs::{PayloadHandle, WriteHandle};
use ito_ports::{
    control::{
        Action, ActionKind, ControlDriver, Outcome, Report, SelectionDriver, StopPageRequest,
    },
    delivery::{CreateDriver, CreateEvidence, InventoryRetry},
    files::{ManagedDriver, Manifest},
    session::DriverSession,
    store::StoreFailure,
};

// Driver slot order differs from file ID order and includes padding.
pub(super) const ENABLED: [bool; 3] = [false, false, true];

pub(super) struct Driver {
    session: Session,
    owner: RefCell<Option<WriteHandle>>,
    applied: Cell<Option<Action>>,
    expected: Cell<Option<SelectionKey>>,
    inspections: Cell<usize>,
}

impl Driver {
    pub(super) fn new(session: Session) -> Self {
        Self {
            session,
            owner: RefCell::default(),
            applied: Cell::default(),
            expected: Cell::default(),
            inspections: Cell::default(),
        }
    }

    pub(super) fn apply(&self, action: Action, handle: PayloadHandle) {
        if let Some(previous) = self.applied.get() {
            assert_ne!(previous.kind, action.kind);
            assert_ne!(previous.id, action.id);
        }
        self.owner
            .borrow_mut()
            .as_mut()
            .expect("live owner")
            .install_payloads(handle)
            .expect("same container");
        self.applied.set(Some(action));
    }

    pub(super) fn inspections(&self) -> usize {
        self.inspections.get()
    }

    pub(super) fn expect_selection(&self, key: SelectionKey) {
        assert!(self.expected.replace(Some(key)).is_none());
    }

    pub(super) fn probe(&self, file_id: FileId) -> Result<(), StoreFailure> {
        self.owner
            .borrow_mut()
            .as_mut()
            .expect("live owner")
            .write_payload(file_id, &[])
    }

    pub(super) fn close(self) {
        self.owner
            .into_inner()
            .expect("original writer")
            .close()
            .expect("flush");
    }
}

impl DriverSession for Driver {
    fn session(&self) -> Session {
        self.session
    }
}

impl CreateDriver for Driver {
    fn create(&self, _: CreateAttempt, _: Download) -> CreateEvidence {
        panic!("missing auxiliary handle")
    }

    fn inventory(&self, _: CreateAttempt) -> Result<CreateEvidence, InventoryRetry> {
        panic!("creation already confirmed")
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
        _: &Manifest,
        handle: WriteHandle,
    ) -> CreateEvidence {
        assert!(self.owner.replace(Some(handle)).is_none());
        ito_contracts::writer(attempt, 9)
    }
}

impl ControlDriver for Driver {
    fn control(&self, _: Action, _: StopPageRequest) -> Report {
        panic!("unexpected control dispatch after restart")
    }

    fn inspect_control(&self, mut action: Action, _: StopPageRequest) -> Report {
        assert_eq!(self.applied.get(), Some(action));
        self.inspections.set(self.inspections.get() + 1);
        let outcome = match self.inspections.get() {
            1 => Outcome::Unknown,
            2 => Outcome::Applied,
            3 => Outcome::Selected {
                enabled: ENABLED[..2].to_vec(),
            },
            4 => {
                action.id = NonZeroU64::new(action.id.get() + 1).expect("different action");
                Outcome::Selected {
                    enabled: ENABLED.to_vec(),
                }
            }
            5 => Outcome::Selected {
                enabled: ENABLED.to_vec(),
            },
            _ => panic!("already confirmed"),
        };
        Report { action, outcome }
    }
}

impl SelectionDriver<PayloadHandle> for Driver {
    fn select(&self, action: Action, choice: &Selection, pins: PayloadHandle) -> Report {
        // Only a new user command can authorize the surviving receiver to
        // install another group. Inspections cannot manufacture this right.
        assert_eq!(self.expected.take(), Some(choice.key()), "unexpected send");
        assert_eq!(action.kind, ActionKind::Select(choice.key()));
        self.apply(action, pins);
        let enabled = choice.priorities(choice.manifest()).expect("priorities");
        Report {
            action,
            outcome: Outcome::Selected { enabled },
        }
    }
}
