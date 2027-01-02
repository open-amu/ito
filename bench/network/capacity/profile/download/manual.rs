//! Hold the original host on a 25 ms transfer waiter. Read completion and
//! renew the network observation once per second, as the profile does.

mod connections;

use super::*;
use ito_contracts::{Database, Host, selection::verify_selection};
use ito_credentials::Vault;
use ito_domain::{
    Binding, ManifestId, NetworkCapabilities, NetworkContext, RequestId, Selection, SourcePrivacy,
};
use ito_fs::{Root, WriteHandle};
use ito_libtorrent::Libtorrent;
use ito_ports::{
    acceptance::{Command, Request, Select},
    control::Progress,
    files::{FileKind, SelectionInput, Target},
    network::{NetworkDriver, TrackerProtocol},
};
use ito_runtime::{AnnounceProgress, ElapsedClock, NetworkProgress, TrackerSlot, TrackerTarget};
use std::num::{NonZeroU8, NonZeroU16};

type Driver = Libtorrent<WriteHandle>;

fn bind(
    work: &Workload,
    host: &Host,
    root: &Root,
    vault: &Vault<'_>,
    owner: &ito_contracts::Client,
) -> (Driver, Binding) {
    let targets = [
        Target {
            path: "edge".into(),
            kind: FileKind::Boundary,
        },
        Target {
            path: "checkpoint".into(),
            kind: FileKind::Control,
        },
    ];
    let first = host
        .files(root)
        .sources(vault)
        .create_with_metainfo(
            owner.create(1, 1, 1),
            &targets,
            &work.sources,
            work.info.metainfo_bytes(),
        )
        .expect("store");
    let task = host.snapshot(owner.scope, first.task);
    let manifest = ManifestId::new(first.task.get()).expect("layout");
    let driver = Driver::with_trackers(
        host.session,
        host.history,
        task.download(),
        manifest,
        work.info.metainfo_bytes().bytes().to_vec(),
        256,
    )
    .expect("register");
    host.delivery(&driver)
        .dispatch_files(first.task, root)
        .expect("dispatch");
    let task = host.snapshot(owner.scope, first.task);
    let binding = task.writers().bindings().next().expect("writer");
    let deadline = Instant::now() + WAIT;
    loop {
        let observed = driver.pump(binding).expect("metadata");
        assert_eq!(observed.network_bytes, 0);
        if observed.idle && observed.checked {
            break;
        }
        retry(deadline);
    }
    let request = Request {
        scope: owner.scope,
        window: owner.window,
        command: Command::Select(Select {
            task: first.task,
            request: RequestId::new(2).expect("select"),
            expected: task.control_version(),
        }),
    };
    let layout = work.info.layout(manifest).expect("layout");
    let choice = Selection::new(&layout, manifest, &[FileId::new(1).expect("file")]).expect("all");
    verify_selection(
        host,
        root,
        &driver,
        request,
        SelectionInput::new(binding, choice).expect("choice"),
        |mut progress| {
            while progress == Progress::Uncertain {
                retry(deadline);
                progress = host.controls(&driver).drive(binding)?;
            }
            Ok(progress)
        },
    );
    host.checkpoints(&driver)
        .periodic(binding)
        .expect("initial checkpoint");
    (driver, binding)
}

pub(super) fn run(work: Workload, grant: Option<(u32, bool)>) {
    let db = Database::temporary();
    let host = db.create();
    let root = Root::register(&work.root, host.history.profile).expect("managed root");
    let vault = Vault::new(work.keys.as_ref(), host.history.profile, work.key_version);
    vault.provision().expect("keys");
    let owner = host.client(1);
    let (driver, binding) = bind(&work, &host, &root, &vault, &owner);
    let network = host.network().with_drivers(&driver);
    let policy = network
        .configure_shared(
            &network.policy().expect("initial"),
            work.settings,
            Default::default(),
            grant.map_or(NonZeroU8::new(8).expect("eight sessions"), |_| {
                NonZeroU8::MIN
            }),
        )
        .expect("grant");
    let all = NetworkCapabilities::ALL;
    let context = NetworkContext {
        build: all,
        driver: driver.network_capabilities().expect("driver"),
        source: all,
        probe: all,
        user: all,
        privacy: SourcePrivacy::Public,
        output_authorized: true,
    };
    let renew = || {
        let target = network.prepare(&policy, binding).expect("target");
        let NetworkProgress::Ready(actual) = network.drive(&target, context).expect("publish")
        else {
            return false;
        };
        if actual == NetworkSettings::CLOSED {
            return false;
        }
        if grant.is_some() {
            assert_eq!(actual, work.settings);
        }
        true
    };
    let deadline = Instant::now() + WAIT;
    while !renew() {
        retry(deadline);
    }
    let task = host.snapshot(owner.scope, binding.attempt.execution.task);
    assert!(task.checkpoint_serial().is_some());
    driver.start_transfer(&task).expect("start");
    let target = TrackerTarget {
        scope: owner.scope,
        binding,
        slot: TrackerSlot::Initial(NonZeroU16::MIN),
        protocol: TrackerProtocol::Http,
    };
    let client = ito_tracker::Client::new(WAIT).expect("tracker");
    let clock = ElapsedClock::default();
    let sent = network
        .announce(&policy, target, &vault.trackers(&client), &clock, false)
        .expect("announce");
    if let Some((limit, playback)) = grant {
        assert!(
            matches!(sent, AnnounceProgress::Sent { offered, .. } if offered == limit as usize)
        );
        connections::measure(&host, &root, &owner, &driver, binding, playback);
        assert!(renew());
    } else {
        assert!(matches!(sent, AnnounceProgress::Sent { offered: 1, .. }));
        finish(&host, &driver, binding, deadline, renew);
    }

    let mut closing = host
        .managed_shutdown(&driver, &root, &[binding])
        .expect("shutdown");
    loop {
        match closing.close(WAIT).expect("retire") {
            ShutdownState::Clean => break,
            ShutdownState::Pending => retry(deadline),
            ShutdownState::TimedOut => panic!("failed to drain"),
        }
    }
    drop(closing);
    driver.close().expect("join");
    if grant.is_some() {
        sample("closed", Duration::ZERO);
    }
}

fn finish(
    host: &Host,
    driver: &Driver,
    binding: Binding,
    deadline: Instant,
    renew: impl Fn() -> bool,
) {
    let worker = host.checkpoints(driver);
    let mut waiter = driver.transfer_waiter(binding).expect("waiter");
    let mut observe = Instant::now();
    loop {
        assert!(Instant::now() < deadline, "incomplete transfer");
        let observed = driver.pump(binding).expect("transfer");
        assert!(!observed.needs_recheck && observed.loss_epoch == 0);
        if Instant::now() >= observe {
            assert!(renew());
            if worker
                .completion(binding)
                .expect("completion")
                .all_verified()
            {
                break;
            }
            observe = Instant::now() + Duration::from_secs(1);
        }
        waiter.wait(Duration::from_millis(25)).expect("wait");
    }
    sample("verified", Duration::ZERO);
    drop(waiter);
}
