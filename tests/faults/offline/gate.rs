//! A stale inventory can claim the previous writer exited. Check every
//! mismatch before attempting the drain, while the real writer still owns it.

use super::*;
use ito_domain::{InstanceId, SourceId};
use ito_ports::{
    checkpoint::SessionExit,
    recovery::ProfileInventory,
    session::{DriverResolver, DriverSession},
    store::{History, ProfileId},
};

type Native = Libtorrent<WriteHandle>;

struct Registry<'a>([&'a Native; 2]);

impl DriverResolver for Registry<'_> {
    type Driver = Native;

    fn resolve(&self, session: Session) -> Option<&Native> {
        self.0
            .into_iter()
            .find(|driver| driver.session() == session)
    }
}

fn denied(
    trial: &Trial,
    drivers: &impl DriverResolver<Driver = Native>,
    successor: Session,
    inventory: &ProfileInventory,
) {
    let task = trial.snapshot();
    let survey = exit::Contradiction(inventory.clone());
    assert!(matches!(
        SessionExit::verify(trial.host.history, &task, successor, drivers, &survey),
        Err(StoreFailure::Unauthorized)
    ));
    let worker = trial.host.checkpoints(drivers);
    assert_eq!(
        worker.release_after_exit(task.execution().task, successor, &trial.root, &survey),
        Err(StoreFailure::Unauthorized.into())
    );
}

#[test]
fn a_resolvable_writer_or_mismatched_successor_or_inventory_cannot_authorize_release() {
    let trial = Trial::new(pieces::metadata(), 64);
    let active = trial.confirm(&[file(2)]);
    let task_id = active.execution().task;
    let request = trial.client.remove(3, task_id, active.control_version());
    trial.host.service.submit(request).expect("remove");
    let before = trial.snapshot();
    let totals = trial.db.totals();
    let old = trial.driver.session();
    let history = trial.host.history;
    let layout = trial.manifest.manifest_id();
    let empty = ProfileInventory {
        history,
        sessions: vec![old],
        writers: vec![],
    };
    let older = Session {
        epoch: InstanceEpoch::new(old.epoch.get() - 1).expect("older"),
        ..old
    };
    let later = Session {
        epoch: InstanceEpoch::new(old.epoch.get() + 1).expect("later"),
        ..old
    };
    let other = Session {
        instance: InstanceId::new(old.instance.get() + 1).expect("other instance"),
        ..later
    };
    let foreign = History {
        profile: ProfileId::new(history.profile.get() + 1).expect("another profile"),
        ..history
    };
    let different = ManifestId::new(layout.get() + 1).expect("other layout");

    let download = active.download();
    let mut unrelated = download;
    unrelated.source = SourceId::new(download.source.get() + 1).expect("other source");
    // Each invalid successor actually resolves. A missing registry entry
    // would also be denied and could mask a missing identity check.
    for (session, scope, manifest, source) in [
        (older, history, layout, download),
        (other, history, layout, download),
        (later, foreign, layout, download),
        (later, history, different, download),
        (later, history, layout, unrelated),
    ] {
        let driver = wait(|| {
            let metadata = pieces::metadata();
            match Native::new(session, scope, source, manifest, metadata, 64) {
                Ok(driver) => Some(driver),
                Err(DriverError::Pending) => None,
                Err(error) => panic!("registration failed: {error:?}"),
            }
        });
        denied(&trial, &driver, session, &empty);
        driver.close().expect("unused registration");
    }

    let (fresh, driver) = inheritance::successor(&trial.host, &before, layout, &pieces::metadata());
    denied(&trial, &Registry([&trial.driver, &driver]), fresh, &empty);
    let mut stale = empty.clone();
    stale.history = foreign;
    denied(&trial, &driver, fresh, &stale);
    stale.history = history;
    stale.history.epoch = StoreEpoch::new(history.epoch.get() - 1).expect("older store");
    denied(&trial, &driver, fresh, &stale);
    stale.history = history;
    stale.sessions.clear();
    denied(&trial, &driver, fresh, &stale);
    driver.close().expect("unused successor");

    assert_eq!(trial.snapshot(), before);
    assert_eq!(trial.db.totals(), totals);
    assert_eq!(trial.db.stops(), [trial.binding.id.get()]);
    assert_eq!(trial.drive(), Progress::Drained);
    assert_eq!(trial.host.files(&trial.root).release(task_id), Ok(true));
    trial.driver.close().expect("original writer");
}
