//! A bound writer dies without any seal. Only an independent exit proof
//! and custody of its original files can transfer the claim after remount.

#[cfg(windows)]
#[path = "process_lock/windows.rs"]
mod windows;

use ito_contracts::{Host, create_private_directory, managed};
use ito_domain::{Creation, Download, InstanceEpoch, ManifestId, Session};
use ito_fs::Root;
use ito_ports::{
    acceptance::EngineService, checkpoint::SessionRegistration, files::FileStore,
    recovery::RecoverySurvey, session::DriverSession, shutdown::ShutdownStore, store::History,
};
use ito_runtime::{ElapsedClock, Retirements, SystemClock};
use ito_sqlite::{ProcessLock, SqliteStore, StoreError};
use std::{
    ffi::OsStr,
    fs::{self, File},
    io::{self, Read, Write},
    path::Path,
    time::Duration,
};

pub(super) fn check(step: &OsStr, dir: &Path) {
    assert!(ProcessLock::is_supported(), "use a qualified host");
    let database = dir.join("tasks.db");
    let files = dir.join("files");
    if step == "owner" {
        #[cfg(windows)]
        create_private_directory(dir).expect("private profile");
        create_private_directory(&files).expect("private root");
        let (store, lock) = ProcessLock::create(&database, SystemClock).expect("create");
        let host = Host::from_store(store);
        let client = host.client(1);
        let root = Root::register(&files, host.history.profile).expect("register files");
        let receipt = host
            .files(&root)
            .create(client.create(1, 2, 3), &managed::targets())
            .expect("claim");
        lock.register(host.session).expect("reserve");
        let (_writer, _) = managed::bind(&host, client, &root, receipt);
        let task = host.snapshot(client.scope, receipt.task);
        assert!(matches!(task.creation(), Creation::Bound(..)));
        assert!(task.checkpoint_serial().is_none());
        #[cfg(windows)]
        windows::detach(dir, &host, _writer, receipt.task);
        #[cfg(not(windows))]
        {
            host.close();
            lock.check().expect("lock retained at database close");
            println!("BOUND");
            io::stdout().flush().expect("supervisor barrier");
            let _ = io::stdin().read_exact(&mut [0]);
            panic!("expected a kill");
        }
    }
    if step == "busy" {
        let record = dir.join("tasks.db.ito-life");
        let before = fs::read(&record).expect("previous owner record");
        assert!(!before.is_empty());
        let probe = File::open(&record).expect("independent open");
        #[cfg(any(target_os = "macos", windows))]
        probe
            .try_lock()
            .expect("old descriptor no longer excludes us");
        #[cfg(target_os = "linux")]
        assert!(matches!(
            probe.try_lock(),
            Err(fs::TryLockError::WouldBlock)
        ));
        drop(probe);
        assert!(matches!(
            ProcessLock::open(&database, None, SystemClock),
            Err(StoreError::Busy)
        ));
        assert!(matches!(
            SqliteStore::open(&database, None, SystemClock),
            Err(StoreError::Busy)
        ));
        #[cfg(windows)]
        windows::check_busy(dir, &before);
        assert_eq!(fs::read(record).expect("preserved record"), before);
        #[cfg(windows)]
        println!("BUSY UNCHANGED");
        return;
    }
    assert_eq!(step, "recover");
    let (store, lock) = ito_contracts::crash::retry_busy(
        || ProcessLock::open(&database, None, SystemClock),
        |error| matches!(error, StoreError::Busy),
    )
    .expect("open after kill");
    let host = Host::from_store(store);
    let client = host.client(1);
    let id = host
        .service
        .receipt(client.scope, client.create(1, 2, 3).command.id())
        .expect("lookup")
        .expect("original receipt")
        .task;
    let prior = host.snapshot(client.scope, id);
    assert!(matches!(prior.creation(), Creation::Bound(..)));
    assert!(prior.checkpoint_serial().is_none());
    assert!(
        lock.after_execution_exit(host.history, prior.execution())
            .is_some(),
        "exit proof lost after owner death"
    );
    let group = host.store.manifest(host.history, id).expect("claim");
    let root = ito_contracts::crash::register_after_kill(&files, host.history.profile);
    #[cfg(windows)]
    windows::check_contents(dir, &group.name());
    let old = prior.execution().session;
    let session = Session {
        epoch: InstanceEpoch::new(old.epoch.get() + 1).expect("new epoch"),
        ..old
    };
    lock.register(session).expect("reserve replacement");
    let driver = Replacement(session, host.history, prior.download());
    let clock = ElapsedClock::default();
    let retired = Retirements::new(&*host.store, host.history, &driver, &host.scheduler, &clock)
        .retire_after_exit(id, session, &root, &lock)
        .expect("transfer original claim");
    let ready = host.snapshot(client.scope, id);
    assert_eq!(ready.creation(), Creation::Ready);
    assert_eq!(ready.execution(), retired);
    assert_eq!(
        retired.generation.get(),
        prior.execution().generation.get() + 1
    );
    assert!(host.store.manifest(host.history, id).as_ref() == Ok(&group));
    lock.retire(session).expect("joined");
    assert_eq!(
        host.store
            .finish_shutdown(host.history, Duration::from_secs(10)),
        Ok(true)
    );
    lock.close().expect("clean handoff");
    let (store, next) = ProcessLock::open(&database, None, SystemClock).expect("reopen");
    let again = Host::from_store(store);
    assert_eq!(again.snapshot(again.client(1).scope, id), ready);
    assert!(again.store.manifest(again.history, id) == Ok(group));
    again.close();
    next.cancel_startup().expect("return unused reservation");
    #[cfg(windows)]
    println!("RECOVERED TWICE");
}

struct Replacement(Session, History, Download);

impl DriverSession for Replacement {
    fn session(&self) -> Session {
        self.0
    }
}

impl SessionRegistration for Replacement {
    fn registered_for(
        &self,
        history: History,
        download: Download,
        manifest: Option<ManifestId>,
    ) -> bool {
        self.1 == history && self.2 == download && manifest.is_none()
    }
}
