//! Keep the store open after the first stop page commits. Only the parent
//! can end the process before inspection of the missing child.

use std::{cell::Cell, io, num::NonZeroU64, path::Path};

use ito_contracts::{Host, fake};
use ito_domain::{Binding, BindingId, Session};
use ito_ports::{
    control::{
        Action, ActionKind, Child, ControlDriver, Outcome, Progress, Report, StopPageRequest,
    },
    session::DriverSession,
};

struct FirstPage {
    session: Session,
    sent: Cell<Option<Action>>,
}

impl DriverSession for FirstPage {
    fn session(&self) -> Session {
        self.session
    }
}

impl ControlDriver for FirstPage {
    fn control(&self, action: Action, page: StopPageRequest) -> Report {
        assert_eq!(action.kind, ActionKind::Stop);
        assert_eq!(self.sent.replace(Some(action)), None);
        assert_eq!(page.offset, 0);
        assert!(page.limit > 0);
        Report {
            action,
            outcome: Outcome::Stopping {
                total: 2,
                offset: 0,
                children: vec![Child {
                    lifetime: BindingId::new(1).expect("first child"),
                    native: NonZeroU64::MIN,
                    stopped: true,
                    closed: true,
                    detached: false,
                }],
            },
        }
    }

    fn inspect_control(&self, _: Action, _: StopPageRequest) -> Report {
        panic!("only the next host may inspect the stop")
    }
}

pub(super) fn run(path: &Path) {
    let host = Host::attach(path);
    let mut commands = io::stdin().lines();
    let command = commands.next().expect("parent pipe").expect("binding");
    let (attempt, lifetime) = command.split_once(' ').expect("attempt and lifetime");
    let binding = Binding {
        attempt: fake::decode_attempt(attempt).expect("issued create"),
        id: BindingId::new(lifetime.parse().expect("binding ID")).expect("binding"),
    };
    let driver = FirstPage {
        session: host.session,
        sent: Cell::new(None),
    };
    assert_eq!(
        host.controls(&driver).drive(binding),
        Ok(Progress::Stopping)
    );
    let action = driver.sent.get().expect("only stop");
    super::send(&action.id.to_string());
    // A live command pipe keeps the database owner parked until SIGKILL.
    assert!(commands.next().is_none());
}
