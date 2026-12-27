//! Leave one dispatch blocked on its response while another caller removes it.

use std::{io, path::Path, thread};

use ito_contracts::{Client, Host, fake};
use ito_domain::{CreateAttempt, Download, Session};
use ito_ports::{
    acceptance::{Authorization, EngineService, PrincipalId, Scope, WindowId},
    delivery::{CreateDriver, CreateEvidence, InventoryRetry},
};

use super::send;

/// One fixture process owns one deliberately parked dispatch thread.
/// The call cannot be cancelled. Killing the process or closing the parent
/// pipe ends the fixture and releases the thread and its store reference.
struct BlockedCall {
    session: Session,
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    content_id: Option<ito_ports::sources::ContentId>,
}

impl ito_ports::session::DriverSession for BlockedCall {
    fn session(&self) -> Session {
        self.session
    }
}

impl CreateDriver for BlockedCall {
    fn create(&self, attempt: CreateAttempt, download: Download) -> CreateEvidence {
        send(&fake::create(attempt, download));
        // The parent routes the request to the writer but never forwards its answer.
        loop {
            thread::park();
        }
    }

    fn inventory(&self, _: CreateAttempt) -> Result<CreateEvidence, InventoryRetry> {
        panic!("inventory belongs to the next host");
    }
}

pub(super) fn client(host: &Host, auth: &str) -> Client {
    let (grant, serial) = auth.split_once(' ').expect("grant and window");
    Client {
        scope: Scope {
            profile: host.history.profile,
            epoch: host.history.epoch,
            principal: PrincipalId::new(1).expect("owner"),
            authorization: Authorization::new(grant.parse().expect("grant version"))
                .expect("grant"),
        },
        window: WindowId {
            history: host.history,
            serial: serial.parse().expect("window"),
        },
    }
}

pub(super) fn run(path: &Path, role: &std::ffi::OsStr) {
    let managed = role != "engine";
    let host = Host::attach(path);
    let mut lines = io::stdin().lines();
    let auth = lines.next().expect("command pipe").expect("dispatch");
    let auth = auth.as_str();
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    let (auth, content_id) = if role == "boundary-engine" || role == "historical-engine" {
        let (auth, registration) = auth.rsplit_once(' ').expect("writer registration");
        let mut bytes = registration.split('.');
        let hash = std::array::from_fn(|_| {
            bytes
                .next()
                .expect("complete v1 hash")
                .parse()
                .expect("byte")
        });
        assert!(bytes.next().is_none());
        (auth, Some(ito_ports::sources::ContentId::V1(hash)))
    } else {
        (auth, None)
    };
    let client = client(&host, auth);
    let create = client.create(10, 20, 30);
    if role == "ready" {
        let receipt = ito_runtime::Service::per_task(host.store.clone(), &host.scheduler)
            .submit(create)
            .expect("accept before exit");
        let session = host
            .snapshot(client.scope, receipt.task)
            .execution()
            .session;
        send(&format!(
            "{} {}",
            session.instance.get(),
            session.epoch.get()
        ));
        assert!(lines.next().is_none());
        return;
    }
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    let root = managed.then(|| {
        let files = path.with_extension("files");
        if role == "historical-engine" {
            ito_contracts::crash::register_after_kill(&files, host.history.profile)
        } else {
            ito_fs::Root::register(&files, host.history.profile).expect("reopen")
        }
    });
    let first = if managed {
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        {
            let files = host.files(root.as_ref().expect("files"));
            if let Some(registered) = content_id {
                let receipt = host
                    .service
                    .receipt(client.scope, create.command.id())
                    .expect("authorized")
                    .expect("original create");
                let saved = files
                    .load_metainfo(client.scope, receipt.task)
                    .expect("verified bytes")
                    .expect("native writer");
                assert_eq!(saved.content_id(), registered);
                files.create_with_metainfo(
                    create,
                    &ito_contracts::managed::boundary_targets(),
                    &saved,
                )
            } else {
                files.create(create, &ito_contracts::managed::targets())
            }
            .expect("managed replay")
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        panic!("unsupported")
    } else {
        host.service.submit(create).expect("recover by replay")
    };
    let driver = BlockedCall {
        session: host.session,
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        content_id,
    };
    let store = host.store.clone();
    let scheduler = host.scheduler.clone();
    thread::spawn(move || {
        let delivery =
            ito_runtime::Delivery::new(store.as_ref(), host.history, &driver, &scheduler);
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        if let Some(root) = root {
            delivery
                .dispatch_files(first.task, &root)
                .expect("dispatch group");
            panic!("expected parked call");
        }
        delivery.dispatch(first.task).expect("dispatch");
        panic!("the writer response must stay in flight");
    });

    if role == "historical-engine" {
        // The parent returns the actual older binding, never the answer to
        // the newer call that is still parked on its own pipe barrier.
        let late = lines.next().expect("older answer").expect("binding");
        let (key, id) = late.split_once(' ').expect("attempt and lifetime");
        let old = fake::decode_attempt(key).expect("earlier delivery");
        assert_eq!(old.execution.task, first.task);
        let evidence = ito_contracts::writer(old, id.parse().expect("lifetime"));
        let delivery = host.delivery(&ito_contracts::Offline);
        assert_eq!(delivery.observe(evidence), Ok(true));
        send("historical");
    }

    // The controller waits for the writer before issuing a conflicting command.
    // EOF on the dedicated parent pipe follows the host shutdown path.
    for line in lines {
        let command = line.expect("command");
        if command == "reserve" {
            use ito_ports::acceptance::{AcceptanceStore, Admission};
            assert!(!managed);
            let Admission::Create {
                task, execution, ..
            } = host
                .store
                .prepare(client.create(12, 21, 31))
                .expect("reserve")
            else {
                panic!("expected an unused identity pair")
            };
            send(&format!("reserved {} {}", task.get(), execution.get()));
            continue;
        }
        assert_eq!(command, "remove");
        let remove = client.remove(11, first.task, first.control_version);
        let last = host.service.submit(remove).expect("remove during dispatch");
        send(&format!("removed {}", last.sequence));
    }
    parent_exit(&host);
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
impl ito_ports::files::ManagedDriver<ito_fs::WriteHandle> for BlockedCall {
    fn content_id(&self) -> Option<ito_ports::sources::ContentId> {
        self.content_id
    }

    fn create_files(
        &self,
        attempt: CreateAttempt,
        download: Download,
        manifest: &ito_ports::files::Manifest,
        writer: ito_fs::WriteHandle,
    ) -> CreateEvidence {
        // The sibling reopens the identical group before acknowledging its
        // first write. A gap cannot grant another attempt in Dispatching.
        writer.close().expect("handoff");
        send(&format!(
            "{} {}",
            fake::create(attempt, download),
            ito_contracts::managed::encode(manifest)
        ));
        loop {
            thread::park();
        }
    }
}

/// No local callback can close the sibling writer. A parked call must keep
/// its permit until the process exits without certifying a clean shutdown.
fn parent_exit(host: &Host) {
    use ito_ports::{shutdown::ShutdownParticipant, store::StoreFailure};
    use ito_runtime::shutdown::{Shutdown, ShutdownState};
    use std::time::Duration;

    struct Parked;
    impl ShutdownParticipant for Parked {
        fn stop_reads(&self) -> Result<(), StoreFailure> {
            Ok(())
        }

        fn pause_drivers(&self) -> Result<(), StoreFailure> {
            // The sibling does not acknowledge any call on this pipe.
            Ok(())
        }

        fn finish(&self, _: Duration) -> Result<bool, StoreFailure> {
            panic!("a parked driver cannot be drained")
        }
    }

    let mut shutdown = Shutdown::new(host.store.as_ref(), host.history, &host.scheduler, &Parked);
    let outcome = shutdown
        .close(Duration::from_millis(20))
        .expect("bounded shutdown");
    assert_eq!(outcome, ShutdownState::TimedOut);
    send("dirty");
}
