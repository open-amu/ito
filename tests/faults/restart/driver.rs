//! Adapt the isolated writer to production ports. Never consult the engine DB.

#[path = "driver/survey.rs"]
mod survey;

use std::{num::NonZeroU64, path::Path, sync::Mutex};

use ito_contracts::fake;
use ito_domain::{
    Binding, BindingId, CreateAttempt, CreateRejection, Download, NonExecution, NonExecutionProof,
    RejectionCode, Session,
};
use ito_ports::{
    driver::{CreateDriver, CreateEvidence, InventoryRetry},
    lifecycle::{Action, ActionKind, Child, LifecycleDriver, Outcome, Report},
};

use super::peer::Peer;

pub(super) struct Writer {
    session: Session,
    peer: Mutex<Peer>,
}

impl Writer {
    pub(super) fn start(session: Session, root: &Path) -> Self {
        Self {
            session,
            peer: Mutex::new(Peer::start("writer", root)),
        }
    }

    pub(super) fn request(&self, message: &str) -> String {
        self.peer.lock().expect("writer pipe").request(message)
    }

    pub(super) fn calls(&self) -> usize {
        self.request("count").parse().expect("create count")
    }

    fn evidence(&self, reply: &str, attempt: CreateAttempt) -> CreateEvidence {
        match reply
            .split_ascii_whitespace()
            .collect::<Vec<_>>()
            .as_slice()
        {
            ["bound", id] => CreateEvidence::Bound(Binding {
                attempt,
                id: BindingId::new(id.parse().expect("binding ID")).expect("writer"),
            }),
            ["rejected", "7"] => CreateEvidence::Rejected(CreateRejection {
                attempt,
                reason: RejectionCode::new(7).expect("reason"),
            }),
            ["not_applied"] => CreateEvidence::NotApplied(NonExecution {
                attempt,
                proof: NonExecutionProof::IdempotencyRecord,
            }),
            ["unknown"] => CreateEvidence::OutcomeUnknown(attempt),
            _ => panic!("unexpected create result: {reply}"),
        }
    }

    fn report(&self, verb: &str, action: Action) -> Report {
        let kind = match action.kind {
            ActionKind::Pause => "pause",
            ActionKind::Resume => "resume",
            ActionKind::Stop => "stop",
        };
        let id = match action.legacy_stop_attempt {
            Some(attempt) => {
                assert_eq!(verb, "inspect");
                format!("legacy:{}", attempt.get())
            }
            None => format!(
                "{}:{}:{}",
                action.history.profile.get(),
                action.history.epoch.get(),
                action.id
            ),
        };
        let reply = self.request(&format!(
            "{verb} {} {} {kind} {id}",
            fake::key(action.binding.attempt),
            action.binding.id.get(),
        ));
        let outcome = match reply.as_str() {
            "unknown" => Outcome::Unknown,
            "applied" => Outcome::Applied,
            states if action.kind == ActionKind::Stop => Self::children(action.binding.id, states),
            _ => panic!("unexpected control result: {reply}"),
        };
        Report { action, outcome }
    }

    fn children(binding: BindingId, states: &str) -> Outcome {
        let children = states
            .split_ascii_whitespace()
            .enumerate()
            .map(|(index, state)| {
                assert!(matches!(
                    state,
                    "writing" | "stopped" | "closed" | "detached"
                ));
                let child = binding.get() + 1 + index as u64;
                Child {
                    lifetime: BindingId::new(child).expect("child lifetime"),
                    native: NonZeroU64::new(child).expect("native handle"),
                    stopped: state != "writing",
                    closed: matches!(state, "closed" | "detached"),
                    detached: state == "detached",
                }
            })
            .collect::<Vec<_>>();
        assert_eq!(children.len(), 2);
        Outcome::Stopping(children)
    }
}

impl ito_ports::driver::DriverSession for Writer {
    fn session(&self) -> Session {
        self.session
    }
}

impl CreateDriver for Writer {
    fn create(&self, attempt: CreateAttempt, download: Download) -> CreateEvidence {
        self.evidence(&self.request(&fake::create(attempt, download)), attempt)
    }

    fn inventory(&self, attempt: CreateAttempt) -> Result<CreateEvidence, InventoryRetry> {
        let reply = self.request(&format!("inventory {}", fake::key(attempt)));
        if reply == "in_flight" {
            return Err(InventoryRetry::InFlight);
        }
        Ok(self.evidence(&reply, attempt))
    }
}

impl LifecycleDriver for Writer {
    fn control(&self, action: Action) -> Report {
        self.report("control", action)
    }

    fn inspect_control(&self, action: Action) -> Report {
        self.report("inspect", action)
    }
}
