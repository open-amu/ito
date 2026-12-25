//! The supervisor knows the only native session from its private launch.
//! A normal empty inventory still cannot vouch for the worker's death.

use super::targets;
use ito_contracts::{Client, Database, Host, Totals};
use ito_domain::{Binding, Desired, InstanceId, Session};
use ito_fs::{Root, WriteHandle};
use ito_libtorrent::{DriverError, Libtorrent};
use ito_ports::{
    control::ControlStore,
    files::{FileRoot, FileStore},
    recovery::{LiveWriter, PayloadCustody, ProfileInventory, RecoverySurvey},
    session::DriverSession,
    store::{History, StoreFailure},
};
use ito_runtime::WorkerError;

// Only these opaque launch coordinates cross the supervised pipe.
pub(super) fn identity(history: History, session: Session) -> String {
    format!(
        "owner {} {} {} {}",
        history.profile.get(),
        history.epoch.get(),
        session.instance.get(),
        session.epoch.get()
    )
}

pub(super) struct Exit {
    history: History,
    original: Session,
}

impl RecoverySurvey for Exit {
    fn survey(&self, history: History) -> Option<ProfileInventory> {
        (history == self.history).then(|| ProfileInventory {
            history,
            sessions: vec![self.original],
            writers: Vec::new(),
        })
    }

    fn after_exit(&self, history: History, session: Session) -> Option<ProfileInventory> {
        if session != self.original {
            return None;
        }
        self.survey(history)
    }
}

pub(super) struct Ordinary<'a>(pub(super) &'a Exit);

impl RecoverySurvey for Ordinary<'_> {
    fn survey(&self, history: History) -> Option<ProfileInventory> {
        self.0.survey(history)
    }
}

pub(super) struct Contradiction(pub(super) ProfileInventory);

impl RecoverySurvey for Contradiction {
    fn survey(&self, _history: History) -> Option<ProfileInventory> {
        Some(self.0.clone())
    }

    fn after_exit(&self, history: History, _session: Session) -> Option<ProfileInventory> {
        self.survey(history)
    }
}

impl Exit {
    // Called only after the supervisor matches the pipe identity and
    // kill_at_barrier verifies the OS termination status of this child.
    pub(super) fn reaped(history: History, original: Session) -> Self {
        Self { history, original }
    }

    pub(super) fn release(
        &self,
        db: &Database,
        host: Host,
        client: Client,
        root: Root,
        driver: Libtorrent<WriteHandle>,
        binding: Binding,
    ) {
        let task_id = binding.attempt.execution.task;
        let snapshot = || host.snapshot(client.scope, task_id);
        let before = snapshot();
        let totals = db.totals();
        assert_eq!(before.execution().session, self.original);
        assert_eq!(before.desired(), Desired::Removed);
        assert_eq!((totals.claims, totals.executions), (1, 1));
        assert_eq!(db.stops(), [binding.id.get()]);
        assert_eq!(
            host.controls(&driver).drive(binding),
            Err(WorkerError::DriverNotBuilt(self.original))
        );
        assert_eq!(host.files(&root).release(task_id), Ok(false));
        let fresh = driver.session();
        let worker = host.checkpoints(&driver);
        let wrong = Session {
            instance: InstanceId::new(self.original.instance.get() + 1).expect("other instance"),
            ..fresh
        };
        for invalid in [self.original, wrong] {
            assert_eq!(
                worker.release_after_exit(task_id, invalid, &root, self),
                Err(StoreFailure::Unauthorized.into())
            );
        }
        let mut conflict = self.survey(host.history).expect("original inventory");
        conflict.writers.push(LiveWriter {
            binding,
            output: before.download().output,
            paused: true,
            payloads: PayloadCustody::Retained,
        });
        assert_eq!(
            worker.release_after_exit(task_id, fresh, &root, &Contradiction(conflict)),
            Err(StoreFailure::Unauthorized.into())
        );
        assert_eq!(
            worker.release_after_exit(task_id, fresh, &root, &Ordinary(self)),
            Err(StoreFailure::Unauthorized.into())
        );
        let group = host.store.manifest(host.history, task_id).expect("files");
        let held = root.drain(&group).expect("independent lease");
        let release = || worker.release_after_exit(task_id, fresh, &root, self);
        assert_eq!(release(), Ok(false));
        held.close();
        assert_eq!(db.totals(), totals);
        assert_eq!(snapshot(), before);

        assert_eq!(release(), Ok(true));
        let tombstone = snapshot();
        assert!(tombstone.is_released());
        assert_eq!(tombstone.control_version(), before.control_version());
        assert_eq!(tombstone.revision().get(), before.revision().get() + 1);
        let released = Totals {
            claims: 0,
            events: totals.events + 1,
            ..totals
        };
        assert_eq!(db.totals(), released);
        assert_eq!(release(), Ok(false));
        assert_eq!(driver.pump(binding), Err(DriverError::Unauthorized));
        drop(worker);
        driver.close().expect("unused successor");
        host.close();
        let reopened = db.reopen();
        assert_eq!(reopened.snapshot(client.scope, task_id), tombstone);
        assert_eq!(db.totals(), released);
        let previous = reopened
            .store
            .control_snapshot(reopened.history, binding)
            .expect("old control");
        assert!(previous.retired);
        let reused = reopened
            .files(&root)
            .create(client.create(11, 4, 3), &targets())
            .expect("reuse output");
        let next = reopened
            .store
            .manifest(reopened.history, reused.task)
            .expect("different group");
        assert_ne!(next.container, group.container);
        assert_eq!(db.totals().claims, 1);
        assert_eq!(reopened.snapshot(client.scope, task_id), tombstone);
        root.close();
        reopened.close();
    }
}
